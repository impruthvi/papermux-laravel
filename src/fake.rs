//! A strict stand-in for the PaperMux service in application tests.

use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::extraction::Service;
use crate::options::ExtractionOptions;
use crate::source::Source;
use crate::{Capability, Document, InputFormat, PaperMux, PaperMuxError};

/// An extraction as an application requests it from a fake [`PaperMux`].
pub(crate) struct Request {
    pub(crate) output: Capability,
    pub(crate) source: Source,
    pub(crate) driver: Option<String>,
    pub(crate) format: Option<InputFormat>,
    pub(crate) input_size_limit: u64,
    pub(crate) options: Option<ExtractionOptions>,
}

/// A source as a fake identifies it: by name, never by reading it.
#[derive(Clone, PartialEq, Eq)]
enum Described {
    File(PathBuf),
    Bytes(Vec<u8>),
    Upload(String),
    Disk { disk: String, key: String },
}

impl Described {
    fn kind(&self) -> &'static str {
        match self {
            Self::File(_) => "file",
            Self::Bytes(_) => "bytes",
            Self::Upload(_) => "upload",
            Self::Disk { .. } => "disk",
        }
    }
}

impl From<&Source> for Described {
    fn from(source: &Source) -> Self {
        match source {
            Source::File(path) => Self::File(path.clone()),
            Source::Bytes(bytes) => Self::Bytes(bytes.clone()),
            Source::Upload(file) => Self::Upload(file.client_name().to_owned()),
            Source::Disk { disk, key } => Self::Disk {
                disk: disk.clone(),
                key: key.clone(),
            },
        }
    }
}

/// An extraction a test expects a fake [`PaperMux`] to receive, described
/// the way the application builds it.
///
/// Start from the same source the application uses, then add the settings
/// the application gives the extraction:
///
/// ```
/// use papermux_laravel::{ExpectedExtraction, InputFormat};
///
/// # #[derive(PartialEq)] struct RowOptions { delimiter: char }
/// let expected = ExpectedExtraction::disk("documents", "objects/8f2c41")
///     .format(InputFormat::Csv)
///     .driver("csv-rows")
///     .options(RowOptions { delimiter: ';' })
///     .max_input_bytes(1024 * 1024);
/// ```
///
/// Every setting must match exactly, and a setting left out matches only an
/// extraction that leaves it out too: without [`driver`](Self::driver), only
/// an extraction with the default driver matches; without
/// [`options`](Self::options), only one without options. The requested
/// output defaults to Markdown; use [`document`](Self::document) for structured output.
///
/// Its `Debug` output shows the source's kind and the settings, never the
/// source's location or contents or the options' values.
#[derive(Clone)]
#[must_use = "an expected extraction does nothing until it is given to a fake or an assertion"]
pub struct ExpectedExtraction {
    source: Described,
    driver: Option<String>,
    format: Option<InputFormat>,
    input_size_limit: u64,
    options: Option<ExpectedOptions>,
    output: Capability,
}

/// Options an expected extraction must carry, compared by value but never
/// shown.
#[derive(Clone)]
struct ExpectedOptions {
    type_name: &'static str,
    matches: Arc<dyn Fn(&ExtractionOptions) -> bool + Send + Sync>,
}

impl ExpectedExtraction {
    fn new(source: Described, format: Option<InputFormat>) -> Self {
        Self {
            source,
            driver: None,
            format,
            input_size_limit: PaperMux::DEFAULT_INPUT_SIZE_LIMIT,
            options: None,
            output: Capability::Markdown,
        }
    }

    /// An extraction from a local file at `path`, as
    /// [`PaperMux::file`] requests it. The file need not exist.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self::new(Described::File(path.into()), None)
    }

    /// An extraction from these exact bytes in `format`, as
    /// [`PaperMux::bytes`] requests it.
    pub fn bytes(bytes: impl Into<Vec<u8>>, format: InputFormat) -> Self {
        Self::new(Described::Bytes(bytes.into()), Some(format))
    }

    /// An extraction from an upload whose client filename is `client_name`,
    /// as [`PaperMux::upload`] requests it.
    pub fn upload(client_name: impl Into<String>) -> Self {
        Self::new(Described::Upload(client_name.into()), None)
    }

    /// An extraction from the object `key` on the storage disk named `disk`,
    /// as [`PaperMux::disk`] requests it. The disk need not be configured.
    pub fn disk(disk: impl Into<String>, key: impl Into<String>) -> Self {
        Self::new(
            Described::Disk {
                disk: disk.into(),
                key: key.into(),
            },
            None,
        )
    }

    /// Expects the extraction to select the driver `name` with
    /// [`Extraction::driver`](crate::Extraction::driver). Without it, the
    /// extraction must use the default driver.
    pub fn driver(mut self, name: impl Into<String>) -> Self {
        self.driver = Some(name.into());
        self
    }

    /// Expects the extraction to name `format` with
    /// [`Extraction::format`](crate::Extraction::format) instead of leaving
    /// it to the filename.
    pub fn format(mut self, format: InputFormat) -> Self {
        self.format = Some(format);
        self
    }

    /// Expects the extraction to lower its input size limit with
    /// [`Extraction::max_input_bytes`](crate::Extraction::max_input_bytes).
    ///
    /// A fake applies [`PaperMux::DEFAULT_INPUT_SIZE_LIMIT`] as the
    /// application's limit, so, as in a real extraction, a larger value
    /// has no effect.
    pub fn max_input_bytes(mut self, limit: u64) -> Self {
        self.input_size_limit = self.input_size_limit.min(limit);
        self
    }

    /// Expects the extraction to carry options equal to `options`, given
    /// with [`Extraction::options`](crate::Extraction::options). Without it,
    /// the extraction must carry none.
    ///
    /// Options are compared by value but never shown in diagnostics.
    pub fn options<O: PartialEq + Send + Sync + 'static>(mut self, options: O) -> Self {
        self.options = Some(ExpectedOptions {
            type_name: std::any::type_name::<O>(),
            matches: Arc::new(move |actual| actual.get::<O>() == Some(&options)),
        });
        self
    }

    /// Expects structured output for assertions and [`PaperMux::fails`].
    /// [`PaperMux::returns_document`] selects this automatically.
    pub fn document(mut self) -> Self {
        self.output = Capability::Document;
        self
    }

    fn matches(&self, request: &Recorded) -> bool {
        self.differences(request).is_empty()
    }

    /// What about `request` differs from this expectation, naming fields
    /// and safe settings but never locations, contents or option values.
    fn differences(&self, request: &Recorded) -> Vec<String> {
        let mut differences = Vec::new();
        match (&self.source, &request.source) {
            (expected, actual) if expected.kind() != actual.kind() => differences.push(format!(
                "source (expected {}, got {})",
                expected.kind(),
                actual.kind()
            )),
            (
                Described::Disk { disk, key },
                Described::Disk {
                    disk: actual_disk,
                    key: actual_key,
                },
            ) => {
                if disk != actual_disk {
                    differences.push("disk name".to_owned());
                }
                if key != actual_key {
                    differences.push("source location".to_owned());
                }
            }
            (expected, actual) if expected != actual => differences.push(
                match expected {
                    Described::Bytes(_) => "source contents",
                    Described::Upload(_) => "upload filename",
                    Described::File(_) | Described::Disk { .. } => "source location",
                }
                .to_owned(),
            ),
            _ => {}
        }
        if self.driver != request.driver {
            differences.push(format!(
                "driver (expected {}, got {})",
                DriverName(self.driver.as_deref()),
                DriverName(request.driver.as_deref())
            ));
        }
        if self.format != request.format {
            differences.push(format!(
                "format (expected {}, got {})",
                FormatHint(self.format),
                FormatHint(request.format)
            ));
        }
        if self.input_size_limit != request.input_size_limit {
            differences.push(format!(
                "max_input_bytes (expected {}, got {})",
                self.input_size_limit, request.input_size_limit
            ));
        }
        match (&self.options, &request.options) {
            (None, None) => {}
            (Some(expected), Some(actual)) if expected.type_name != actual.type_name() => {
                differences.push(format!(
                    "options type (expected {}, got {})",
                    expected.type_name,
                    actual.type_name()
                ));
            }
            (Some(expected), Some(actual)) => {
                if !(expected.matches)(actual) {
                    differences.push("options value".to_owned());
                }
            }
            (expected, actual) => differences.push(format!(
                "options (expected {}, got {})",
                OptionsName(expected.as_ref().map(|options| options.type_name)),
                OptionsName(actual.as_ref().map(ExtractionOptions::type_name))
            )),
        }
        if self.output != request.output {
            differences.push(format!(
                "output (expected {:?}, got {:?})",
                self.output, request.output
            ));
        }
        differences
    }

    fn shape(&self) -> Shape<'_> {
        Shape {
            source: self.source.kind(),
            driver: self.driver.as_deref(),
            format: self.format,
            input_size_limit: self.input_size_limit,
            options: self.options.as_ref().map(|options| options.type_name),
            output: self.output,
        }
    }
}

/// Shows the expectation's shape, never its source's location or contents
/// or its options' values.
impl fmt::Debug for ExpectedExtraction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ExpectedExtraction({})", self.shape())
    }
}

/// The settings of an extraction that diagnostics may show.
struct Shape<'a> {
    source: &'static str,
    driver: Option<&'a str>,
    format: Option<InputFormat>,
    input_size_limit: u64,
    options: Option<&'static str>,
    output: Capability,
}

impl fmt::Display for Shape<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (driver: {}, format: {}, max_input_bytes: {}, options: {}, output: {:?})",
            self.source,
            DriverName(self.driver),
            FormatHint(self.format),
            self.input_size_limit,
            OptionsName(self.options),
            self.output
        )
    }
}

struct DriverName<'a>(Option<&'a str>);

impl fmt::Display for DriverName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => f.write_str("default"),
            Some(name) => write!(f, "`{name}`"),
        }
    }
}

struct FormatHint(Option<InputFormat>);

impl fmt::Display for FormatHint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => f.write_str("inferred"),
            Some(format) => write!(f, "{format:?}"),
        }
    }
}

struct OptionsName(Option<&'static str>);

impl fmt::Display for OptionsName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.unwrap_or("none"))
    }
}

/// A request as a fake recorded it, without its source's contents read.
struct Recorded {
    source: Described,
    driver: Option<String>,
    format: Option<InputFormat>,
    input_size_limit: u64,
    options: Option<ExtractionOptions>,
    output: Capability,
}

impl Recorded {
    fn shape(&self) -> Shape<'_> {
        Shape {
            source: self.source.kind(),
            driver: self.driver.as_deref(),
            format: self.format,
            input_size_limit: self.input_size_limit,
            options: self.options.as_ref().map(ExtractionOptions::type_name),
            output: self.output,
        }
    }
}

impl From<&Request> for Recorded {
    fn from(request: &Request) -> Self {
        Self {
            source: Described::from(&request.source),
            driver: request.driver.clone(),
            format: request.format,
            input_size_limit: request.input_size_limit,
            options: request.options.clone(),
            output: request.output,
        }
    }
}

/// What a fake answers one expected extraction with.
type Outcome = Result<Response, PaperMuxError>;

enum Response {
    Markdown(String),
    Document(Document),
}

/// A fake's programmed extractions and every request it received.
pub(crate) struct Fake {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Programmed extractions, each answering one request, in order.
    programmed: Vec<(ExpectedExtraction, Option<Outcome>)>,
    /// Every extraction requested, in order.
    recorded: Vec<Recorded>,
    /// How many requests matched no programmed extraction.
    unexpected: usize,
    default_formats: Formats,
    /// The named drivers a test declared, with the formats each supports.
    drivers: Vec<(String, Formats)>,
}

#[derive(Default)]
struct Formats {
    supported: Option<Vec<InputFormat>>,
    documents: Option<Vec<InputFormat>>,
}

impl Formats {
    fn check(&self, format: InputFormat, output: Capability) -> Result<(), PaperMuxError> {
        if self
            .supported
            .as_ref()
            .is_some_and(|formats| !formats.contains(&format))
        {
            return Err(PaperMuxError::UnsupportedFormat);
        }
        if output == Capability::Document
            && self
                .documents
                .as_ref()
                .is_some_and(|formats| !formats.contains(&format))
        {
            return Err(PaperMuxError::UnsupportedCapability);
        }
        Ok(())
    }
}

impl State {
    /// Lists the programmed extractions still waiting, with how each
    /// differs from `request`, or says there are none.
    fn pending_against(&self, request: &Recorded) -> String {
        let program = match request.output {
            Capability::Markdown => "`.returns(..)` or `.fails(..)`",
            Capability::Document => {
                "`.returns_document(..)` or `.fails(expected.document(), error)`"
            }
        };
        let pending: Vec<String> = self
            .pending()
            .enumerate()
            .map(|(index, expected)| {
                format!(
                    "  {}. {}\n     differs in: {}",
                    index + 1,
                    expected.shape(),
                    expected.differences(request).join(", ")
                )
            })
            .collect();
        if pending.is_empty() {
            return format!("No extractions are programmed: answer it with {program} on the fake.");
        }
        format!(
            "None of the programmed extractions still waiting matches it:\n{}\n\
             Program it with {program} on the fake, or fix the request.",
            pending.join("\n")
        )
    }

    /// Lists every recorded request, numbered, or says there were none.
    fn requested(&self, differing_from: Option<&ExpectedExtraction>) -> String {
        if self.recorded.is_empty() {
            return "No extractions were requested.".to_owned();
        }
        let requested: Vec<String> = self
            .recorded
            .iter()
            .enumerate()
            .map(|(index, recorded)| {
                let differences = differing_from.map_or_else(String::new, |expected| {
                    format!(
                        "\n     differs in: {}",
                        expected.differences(recorded).join(", ")
                    )
                });
                format!("  {}. {}{differences}", index + 1, recorded.shape())
            })
            .collect();
        format!("Requested:\n{}", requested.join("\n"))
    }

    /// Why the fake's expectations were not met when it was dropped, if
    /// they were not.
    fn unmet(&self) -> Option<String> {
        let pending: Vec<String> = self
            .pending()
            .enumerate()
            .map(|(index, expected)| format!("  {}. {}", index + 1, expected.shape()))
            .collect();
        let mut problems = Vec::new();
        if self.unexpected > 0 {
            problems.push(format!(
                "{} unexpected extraction{} failed when requested.",
                self.unexpected,
                if self.unexpected == 1 { "" } else { "s" }
            ));
        }
        if !pending.is_empty() {
            problems.push(format!(
                "{} programmed extraction{} never requested:\n{}",
                pending.len(),
                if pending.len() == 1 { " was" } else { "s were" },
                pending.join("\n")
            ));
        }
        (!problems.is_empty()).then(|| format!("PaperMux fake: {}", problems.join("\n")))
    }

    /// The programmed extractions no request has used yet, in order.
    fn pending(&self) -> impl Iterator<Item = &ExpectedExtraction> {
        self.programmed
            .iter()
            .filter(|(_, outcome)| outcome.is_some())
            .map(|(expected, _)| expected)
    }

    fn formats(&self, driver: Option<&str>) -> Result<&Formats, PaperMuxError> {
        match driver {
            None => Ok(&self.default_formats),
            Some(name) => self
                .drivers
                .iter()
                .rev()
                .find(|(declared, _)| declared == name)
                .map(|(_, formats)| formats)
                .ok_or(PaperMuxError::UnknownDriver),
        }
    }

    /// Whether the default or named driver offers the capability for the
    /// format.
    fn supports(
        &self,
        driver: Option<&str>,
        format: InputFormat,
        capability: Capability,
    ) -> Result<bool, PaperMuxError> {
        Ok(self.formats(driver)?.check(format, capability).is_ok())
    }

    /// Rejects the request as a real service would before reading its
    /// source, in the same order: an unknown driver, an unresolvable format,
    /// then a format the driver does not support. Only names and hints are
    /// consulted.
    fn check(&self, request: &Request) -> Result<(), PaperMuxError> {
        let driver = request.driver.as_deref();
        let formats = self.formats(driver)?;
        let format = request.source.format(request.format)?;
        formats.check(format, request.output)
    }
}

impl Fake {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers discovery from the configured capabilities. Discovery is not
    /// an extraction: nothing is recorded or consumed.
    pub(crate) fn supports(
        &self,
        driver: Option<&str>,
        format: InputFormat,
        capability: Capability,
    ) -> Result<bool, PaperMuxError> {
        self.state().supports(driver, format, capability)
    }

    pub(crate) fn document(&self, request: Request) -> Result<Document, PaperMuxError> {
        match self.answer(request)? {
            Response::Document(document) => Ok(document),
            Response::Markdown(_) => unreachable!("matched a different capability"),
        }
    }

    pub(crate) fn markdown(&self, request: Request) -> Result<String, PaperMuxError> {
        match self.answer(request)? {
            Response::Markdown(markdown) => Ok(markdown),
            Response::Document(_) => unreachable!("matched a different capability"),
        }
    }

    fn answer(&self, request: Request) -> Outcome {
        let recorded = Recorded::from(&request);
        let mut state = self.state();
        if let Err(rejection) = state.check(&request) {
            state.recorded.push(recorded);
            return Err(rejection);
        }
        let outcome = state
            .programmed
            .iter_mut()
            .find(|(expected, outcome)| outcome.is_some() && expected.matches(&recorded))
            .and_then(|(_, outcome)| outcome.take());
        if let Some(outcome) = outcome {
            state.recorded.push(recorded);
            return outcome;
        }
        let message = format!(
            "PaperMux fake: unexpected extraction: {}\n{}",
            recorded.shape(),
            state.pending_against(&recorded)
        );
        state.recorded.push(recorded);
        state.unexpected += 1;
        drop(state);
        panic!("{message}");
    }
}

/// Fails the test if a programmed extraction was never requested or an
/// unexpected one was, so neither passes unnoticed even when the
/// application swallowed the failure or the test made no
/// [`assert_all_extracted`](PaperMux::assert_all_extracted). Skipped while the thread is already
/// panicking, so it never turns a failure into an abort.
impl Drop for Fake {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        if let Some(message) = self.state().unmet() {
            panic!("{message}");
        }
    }
}

/// Shows how much of the fake is used, never what it was programmed or
/// asked with.
impl fmt::Debug for Fake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state();
        f.debug_struct("PaperMux")
            .field("fake", &true)
            .field("pending", &state.pending().count())
            .field("requested", &state.recorded.len())
            .finish_non_exhaustive()
    }
}

impl PaperMux {
    /// A strict fake for application tests, to register with Laravel's
    /// `app.swap`:
    ///
    /// ```no_run
    /// # use papermux_laravel::{ExpectedExtraction, PaperMux};
    /// # async fn test(app: laravel::Application) {
    /// let papermux = app.swap(PaperMux::fake());
    /// papermux.returns(ExpectedExtraction::file("storage/app/q3.docx"), "# Q3 report");
    /// # }
    /// ```
    ///
    /// Everything that injects [`PaperMux`] afterwards gets the fake. It never
    /// reads a source, resolves a disk or calls a driver. Its default driver
    /// supports every format and it has no named drivers until
    /// [`with_driver`](Self::with_driver) or [`with_document_driver`](Self::with_document_driver) declares them. Nothing is
    /// programmed, so every extraction that passes the checks a real service
    /// makes before reading is unexpected until
    /// [`returns`](Self::returns), [`returns_document`](Self::returns_document) or [`fails`](Self::fails) programs it. See
    /// [Testing](crate#testing).
    ///
    /// Programming and assertion methods work only on a fake, and panic on the
    /// application's real service.
    pub fn fake() -> Self {
        Self {
            service: Service::Fake(Arc::new(Fake {
                state: Mutex::new(State::default()),
            })),
        }
    }

    /// Answers one extraction matching `expected` with `markdown`.
    ///
    /// Each programmed extraction answers a single request, in the order
    /// programmed, so program it again for each extraction the application
    /// makes.
    #[track_caller]
    pub fn returns(&self, expected: ExpectedExtraction, markdown: impl Into<String>) -> &Self {
        assert!(
            expected.output == Capability::Markdown,
            "use `returns_document` for a document expectation"
        );
        self.fake_state()
            .programmed
            .push((expected, Some(Ok(Response::Markdown(markdown.into())))));
        self
    }

    /// Answers one structured extraction with `document`, selecting the
    /// document capability even when `expected` omits it.
    #[track_caller]
    pub fn returns_document(&self, expected: ExpectedExtraction, document: Document) -> &Self {
        self.fake_state()
            .programmed
            .push((expected.document(), Some(Ok(Response::Document(document)))));
        self
    }

    /// Fails one extraction matching `expected` with `error`, as the selected
    /// driver or PaperMux would fail it, such as
    /// [`NeedsOcr`](PaperMuxError::NeedsOcr) or
    /// [`InvalidOptions`](PaperMuxError::InvalidOptions).
    ///
    /// Like [`returns`](Self::returns), it answers a single request.
    #[track_caller]
    pub fn fails(&self, expected: ExpectedExtraction, error: PaperMuxError) -> &Self {
        self.fake_state()
            .programmed
            .push((expected, Some(Err(error))));
        self
    }

    /// Limits the default driver to `formats` for both operations.
    /// Without it, the default driver supports every format.
    ///
    /// [`supports`](Self::supports) answers from it, and an extraction in
    /// another format fails with
    /// [`UnsupportedFormat`](PaperMuxError::UnsupportedFormat), as it would
    /// in a real application, without needing to be programmed. It is still
    /// recorded.
    #[track_caller]
    pub fn supporting(&self, formats: impl IntoIterator<Item = InputFormat>) -> &Self {
        self.fake_state().default_formats.supported = Some(formats.into_iter().collect());
        self
    }

    /// Limits structured output to a subset of the default driver's formats.
    /// By default all supported formats offer both operations. Pass `[]` for Markdown only.
    #[track_caller]
    pub fn supporting_documents(&self, formats: impl IntoIterator<Item = InputFormat>) -> &Self {
        self.fake_state().default_formats.documents = Some(formats.into_iter().collect());
        self
    }

    /// Declares a named driver that extracts only Markdown from `formats`, so
    /// extractions can select it with
    /// [`Extraction::driver`](crate::Extraction::driver) and
    /// [`driver_supports`](Self::driver_supports) can describe it.
    ///
    /// A name that is not declared is unknown, as an unregistered one is in
    /// a real application:
    /// [`UnknownDriver`](PaperMuxError::UnknownDriver).
    #[track_caller]
    pub fn with_driver(
        &self,
        name: impl Into<String>,
        formats: impl IntoIterator<Item = InputFormat>,
    ) -> &Self {
        self.with_document_driver(name, formats, [])
    }

    /// Declares a named driver supporting `formats` for Markdown and the
    /// subset also listed in `documents` for structured extraction.
    #[track_caller]
    pub fn with_document_driver(
        &self,
        name: impl Into<String>,
        formats: impl IntoIterator<Item = InputFormat>,
        documents: impl IntoIterator<Item = InputFormat>,
    ) -> &Self {
        self.fake_state().drivers.push((
            name.into(),
            Formats {
                supported: Some(formats.into_iter().collect()),
                documents: Some(documents.into_iter().collect()),
            },
        ));
        self
    }

    /// Asserts that at least one extraction matching `expected` was
    /// requested, whatever it was answered with.
    ///
    /// On failure, the message lists every requested extraction and how it
    /// differs, never showing a location, contents or option values.
    #[track_caller]
    pub fn assert_extracted(&self, expected: ExpectedExtraction) -> &Self {
        let state = self.fake_state();
        if !state
            .recorded
            .iter()
            .any(|recorded| expected.matches(recorded))
        {
            let message = format!(
                "PaperMux fake: no recorded extraction matches {}\n{}",
                expected.shape(),
                state.requested(Some(&expected))
            );
            drop(state);
            panic!("{message}");
        }
        self
    }

    /// Asserts that every programmed extraction was requested and no
    /// unexpected one was: the check a fake also makes when it is dropped,
    /// at a point the test chooses.
    #[track_caller]
    pub fn assert_all_extracted(&self) -> &Self {
        let unmet = self.fake_state().unmet();
        if let Some(message) = unmet {
            panic!("{message}");
        }
        self
    }

    /// Asserts how many extractions were requested in all, counting
    /// unexpected ones and ones rejected before matching.
    #[track_caller]
    pub fn assert_extracted_count(&self, count: usize) -> &Self {
        let state = self.fake_state();
        let recorded = state.recorded.len();
        if recorded != count {
            let message = format!(
                "PaperMux fake: expected {count} extractions, but {recorded} {} requested.\n{}",
                if recorded == 1 { "was" } else { "were" },
                state.requested(None)
            );
            drop(state);
            panic!("{message}");
        }
        self
    }

    /// Asserts that no extraction was requested.
    #[track_caller]
    pub fn assert_nothing_extracted(&self) -> &Self {
        self.assert_extracted_count(0)
    }

    #[track_caller]
    fn fake_state(&self) -> MutexGuard<'_, State> {
        match &self.service {
            Service::Fake(fake) => fake.state(),
            Service::Real { .. } => panic!(
                "PaperMux: this is the application's real service, which records nothing; \
                 program and assert on the fake from `app.swap(PaperMux::fake())`"
            ),
        }
    }
}
