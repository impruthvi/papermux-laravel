//! PaperMux for Laravel Rust: one API for extracting Markdown from documents
//! across engines.
//!
//! Register [`PaperMuxServiceProvider`] in the application:
//!
//! ```no_run
//! use laravel::Application;
//!
//! Application::configure().with_providers(|providers| {
//!     providers.add(papermux_laravel::PaperMuxServiceProvider);
//! });
//! ```
//!
//! Then inject [`PaperMux`] into a handler, job or command:
//!
//! ```no_run
//! use laravel::container::Inject;
//! use papermux_laravel::PaperMux;
//!
//! async fn report(papermux: Inject<PaperMux>) -> laravel::Result<String> {
//!     Ok(papermux.file("storage/app/report.docx").markdown().await?)
//! }
//! ```
//!
//! Jobs and console commands take the same `Inject<PaperMux>` parameter and
//! get the same service, configured the same way:
//!
//! ```no_run
//! use laravel::console::{Console, command};
//! use laravel::container::Inject;
//! use laravel::queue::{Queueable, job};
//! use papermux_laravel::PaperMux;
//!
//! #[derive(Queueable)]
//! pub struct ImportReport {
//!     pub path: String,
//! }
//!
//! #[job]
//! impl ImportReport {
//!     async fn handle(self, papermux: Inject<PaperMux>) -> laravel::Result<()> {
//!         let markdown = papermux.file(&self.path).markdown().await?;
//!         // Store or index the Markdown...
//!         # let _ = markdown;
//!         Ok(())
//!     }
//! }
//!
//! /// Print a document as Markdown.
//! #[command("report:markdown")]
//! pub async fn print_report(
//!     path: String,
//!     console: &mut Console,
//!     papermux: Inject<PaperMux>,
//! ) -> laravel::Result<()> {
//!     console.line(papermux.file(&path).markdown().await?);
//!     Ok(())
//! }
//! # fn main() {}
//! ```
//!
//! In-memory documents need a format, since bytes have no filename:
//!
//! ```no_run
//! # use papermux_laravel::{InputFormat, PaperMux, PaperMuxError};
//! # async fn example(papermux: &PaperMux, document: Vec<u8>) -> Result<(), PaperMuxError> {
//! let markdown = papermux
//!     .bytes(document, InputFormat::Docx)
//!     .max_input_bytes(2 * 1024 * 1024)
//!     .markdown()
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! Every extraction is limited to the application's input size limit,
//! [`PaperMux::DEFAULT_INPUT_SIZE_LIMIT`] source bytes unless configured
//! otherwise, which a request may lower but not raise. The limit does not
//! bound decompression or parser memory.
//!
//! # Application context
//!
//! Extract inside the application's context. Handlers, jobs and commands run
//! in it, and [`laravel::task::spawn`] carries it into a task. A service
//! moved onto a task without it, such as one started with `tokio::spawn`,
//! still extracts files, uploads and bytes with the built-in driver, but a
//! [storage disk](#storage-disks) cannot be resolved there and fails with
//! [`PaperMuxError::DiskUnavailable`]. A custom driver that calls Laravel
//! helpers needing the context, such as [`laravel::task::spawn_blocking`],
//! fails there with [`PaperMuxError::ParserPanicked`].
//!
//! # Configuration
//!
//! The provider discovers the [`PaperMuxConfig`] section from the
//! environment:
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `PAPERMUX_DRIVER` | `anydoc` | The default driver, used by extractions that name none |
//! | `PAPERMUX_MAX_INPUT_BYTES` | 26214400 (25 MiB) | The application's input size limit |
//! | `PAPERMUX_TIMEOUT_SECONDS` | 60 | Total seconds per [extraction](#deadlines) |
//! | `PAPERMUX_ANYDOC_SLOTS` | 2 | AnyDoc extractions running at once; see [Capacity](#capacity) |
//! | `PAPERMUX_MAX_WAITING` | 16 | Requests waiting per driver before [`PaperMuxError::Overloaded`] |
//!
//! An application can also set them in Rust, after the environment is read:
//!
//! ```no_run
//! use laravel::Application;
//! use papermux_laravel::PaperMuxConfig;
//!
//! Application::configure().with_config(|config, _| {
//!     let papermux = config.section_mut::<PaperMuxConfig>();
//!     papermux.max_input_bytes = 10 * 1024 * 1024;
//!     papermux.timeout_seconds = 30;
//! });
//! ```
//!
//! The completed configuration is checked when the application boots, after
//! every service provider and the application have registered their drivers.
//! The application does not start if a registration is invalid, the limit is
//! zero, a driver has zero extraction slots or slots are configured for an
//! unregistered name, or the default driver is unknown or not compiled in.
//! The boot error is a [`PaperMuxError::InvalidConfiguration`] naming the
//! [`ConfigurationProblem`] and how to fix it. PaperMux never substitutes
//! another driver for the configured one.
//!
//! # Drivers
//!
//! A driver adapts an engine to PaperMux. The `anydoc` feature, enabled by
//! default, registers the built-in `anydoc` driver. Applications and packages
//! register their own [`Driver`]s by name through
//! [`RegistersDrivers::papermux_drivers`], in a service provider's `register`
//! method or the application's `with_services` callback:
//!
//! ```no_run
//! use laravel::Application;
//! use papermux_laravel::{Driver, Input, InputFormat, PaperMuxError, RegistersDrivers};
//!
//! /// Lists each line of plain-text CSV.
//! struct CsvLines;
//!
//! impl Driver for CsvLines {
//!     type Options = ();
//!
//!     fn supports(&self, format: InputFormat) -> bool {
//!         format == InputFormat::Csv
//!     }
//!
//!     async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
//!         let text = std::str::from_utf8(input.bytes())
//!             .map_err(|_| PaperMuxError::InvalidDocument)?;
//!         Ok(text.lines().map(|line| format!("- {line}\n")).collect())
//!     }
//! }
//!
//! Application::configure()
//!     .with_providers(|providers| {
//!         providers.add(papermux_laravel::PaperMuxServiceProvider);
//!     })
//!     .with_services(|app| {
//!         app.papermux_drivers().add("csv-lines", CsvLines);
//!     });
//! ```
//!
//! A driver declares the formats it extracts with [`Driver::supports`] and
//! receives only those. It gets an [`Input`]: the document's bytes, already
//! read within the input size limit, and its resolved [`InputFormat`],
//! already checked against the content's container signature, along with
//! the extraction's typed options. It never sees paths, uploads, storage
//! disks or limits. Each application has its own registry, built
//! while it starts and never changed afterwards. Set `PAPERMUX_DRIVER=csv-lines`
//! to make the driver the default: supported extraction calls stay the same,
//! though formatting and fidelity follow the engine.
//!
//! To use a driver for one extraction only, name it on the request. The
//! service and its default are unchanged, so concurrent and later
//! extractions keep their own selection:
//!
//! ```no_run
//! # use papermux_laravel::{PaperMux, PaperMuxError};
//! # async fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
//! let markdown = papermux
//!     .file("storage/app/manifest.csv")
//!     .driver("csv-lines")
//!     .max_input_bytes(1024 * 1024)
//!     .markdown()
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! An unregistered name fails with [`PaperMuxError::UnknownDriver`], and a
//! built-in driver whose feature is disabled with
//! [`PaperMuxError::DriverUnavailable`], before the source is read.
//!
//! ## Capabilities
//!
//! Every driver extracts Markdown, but not necessarily from every format.
//! Ask before offering a choice to a user or accepting a document:
//!
//! ```no_run
//! # use papermux_laravel::{Capability, InputFormat, PaperMux, PaperMuxError};
//! # fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
//! // The default driver.
//! let pdf = papermux.supports(InputFormat::Pdf, Capability::Markdown);
//! // A driver an extraction would select by name.
//! let csv = papermux.driver_supports("csv-lines", InputFormat::Csv, Capability::Markdown)?;
//! // Every format the default driver extracts.
//! let formats: Vec<InputFormat> = InputFormat::ALL
//!     .iter()
//!     .copied()
//!     .filter(|&format| papermux.supports(format, Capability::Markdown))
//!     .collect();
//! # let _ = (pdf, csv, formats);
//! # Ok(())
//! # }
//! ```
//!
//! Discovery reads no document and runs no parser. It asks each driver's own
//! [`Driver::supports`] declaration, the same one every extraction is checked
//! against, so an extraction PaperMux reports unsupported fails with
//! [`PaperMuxError::UnsupportedFormat`] before its source is read, and one
//! it reports supported reaches the selected driver. Support is about the
//! format, not a particular document, which can still be damaged.
//!
//! ## Driver options
//!
//! Settings every extraction has, such as the format hint, the input size
//! limit and the driver, are methods on [`Extraction`]. Settings only one
//! engine understands are that driver's typed [`Driver::Options`], passed
//! with [`Extraction::options`]:
//!
//! ```no_run
//! # use papermux_laravel::{PaperMux, PaperMuxError};
//! # #[derive(Default)] struct RowOptions { delimiter: Option<char> }
//! # async fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
//! let markdown = papermux
//!     .file("storage/app/manifest.csv")
//!     .driver("csv-rows")
//!     .options(RowOptions { delimiter: Some(';') })
//!     .max_input_bytes(1024 * 1024)
//!     .markdown()
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! Options are checked against the selected driver before the source is
//! read. Options of another type, such as options meant for another driver,
//! fail with [`PaperMuxError::InvalidOptions`] and
//! [`OptionsProblem::Mismatched`]; a value the driver rejects, with
//! [`OptionsProblem::InvalidValue`] naming the option but never its value.
//! Options are never ignored, and belong to their extraction alone. The
//! built-in `anydoc` driver takes none, since its engine has no settings.
//!
//! Handle rejections like any other failure:
//!
//! ```no_run
//! # use papermux_laravel::{PaperMux, PaperMuxError};
//! # async fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
//! match papermux.file("storage/app/upload.pdf").driver("csv-rows").markdown().await {
//!     Ok(markdown) => println!("{markdown}"),
//!     Err(PaperMuxError::UnsupportedFormat) => println!("Choose a CSV file."),
//!     Err(PaperMuxError::InvalidOptions { problem }) => println!("Fix the settings: {problem}."),
//!     Err(error) => return Err(error),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! Every rejection here happens before the source is read or any parser
//! runs. PaperMux never retries, switches to another driver or returns
//! another output in response.
//!
//! ## Custom-only installations
//!
//! Without default features, PaperMux depends on no engine:
//!
//! ```toml
//! papermux-laravel = { version = "0.1", default-features = false }
//! ```
//!
//! The default driver is still `anydoc`, which is then not compiled in, so
//! the application must register a driver and configure it as the default,
//! or it will not boot. The `custom_driver` example shows a complete
//! custom-only application:
//!
//! ```shell
//! cargo run --example custom_driver --no-default-features
//! ```
//!
//! # Uploads
//!
//! Pass an uploaded file straight to [`PaperMux::upload`]. There is no need
//! to store it first:
//!
//! ```no_run
//! use laravel::container::Inject;
//! use laravel::http::UploadedFile;
//! use laravel::validation::Valid;
//! use papermux_laravel::{InputFormat, PaperMux};
//!
//! #[laravel::input]
//! #[validate(anyone)]
//! struct ImportDocument {
//!     #[validate(required)]
//!     document: UploadedFile,
//! }
//!
//! async fn import(
//!     papermux: Inject<PaperMux>,
//!     Valid(form): Valid<ImportDocument>,
//! ) -> laravel::Result<String> {
//!     Ok(papermux
//!         .upload(form.document)
//!         .format(InputFormat::Docx)
//!         .max_input_bytes(5 * 1024 * 1024)
//!         .markdown()
//!         .await?)
//! }
//! ```
//!
//! The format hint comes from the client's filename unless named with
//! [`Extraction::format`]. The name is never used as a path, and the
//! client's content type is ignored. Laravel's `LimitUploads` (16 MiB by
//! default) bounds the whole multipart form before the handler runs.
//! PaperMux's input size limit then bounds the bytes it reads from the
//! upload. Accepting an upload does not make an untrusted document safe to
//! extract in process.
//!
//! # Storage disks
//!
//! Name a disk from the application's `config.filesystems` and an object key.
//! PaperMux reads the object through Laravel's storage, so there is no need to
//! download or copy it first:
//!
//! ```no_run
//! use laravel::container::Inject;
//! use papermux_laravel::{InputFormat, PaperMux};
//!
//! async fn summarize(papermux: Inject<PaperMux>) -> laravel::Result<String> {
//!     let report = papermux
//!         .disk("local", "reports/annual-report.pdf")
//!         .markdown()
//!         .await?;
//!     // An opaque key names no format, so name it.
//!     let contract = papermux
//!         .disk("documents", "objects/8f2c41")
//!         .format(InputFormat::Docx)
//!         .max_input_bytes(5 * 1024 * 1024)
//!         .markdown()
//!         .await?;
//!     Ok(format!("{report}\n\n{contract}"))
//! }
//! ```
//!
//! Nothing is looked up when the request is built. When an output is
//! requested, the format is resolved from the hint or the key's extension
//! (the object's stored content type is ignored). Only then is the disk
//! resolved and the object opened as a stream. A reported size over the limit
//! is rejected before any content is read. The stream itself is then cut off
//! as soon as it passes the limit, so missing or understated metadata cannot
//! bypass it. An undefined or misconfigured disk fails with
//! [`PaperMuxError::DiskUnavailable`] and never falls back to the default
//! disk, as does any disk outside the [application
//! context](#application-context).
//!
//! # Supported formats
//!
//! The default `anydoc` driver extracts Markdown from these
//! [`InputFormat`]s, each tested with a real document:
//!
//! | Family | Formats | Markdown |
//! |---|---|---|
//! | Word processing | DOCX, DOC, ODT | Headings, emphasis, lists, tables |
//! | Rich text | RTF | Emphasis, lists, tables |
//! | Spreadsheets | XLSX, XLS, ODS, CSV | One table per sheet, under the sheet's name |
//! | Presentations | PPTX, PPT, ODP | Slide text and bullet lists, in slide order |
//! | Publications | EPUB | Chapters in reading order |
//! | PDF | PDF with a text layer | Headings, emphasis, lists and tables where the layout shows them |
//!
//! A file's format is inferred from its extension, matched
//! case-insensitively. Any other extension fails with
//! [`PaperMuxError::UnsupportedFormat`] before the file is opened; name the
//! format explicitly to extract a file stored under an opaque key:
//!
//! ```no_run
//! # use papermux_laravel::{InputFormat, PaperMux, PaperMuxError};
//! # async fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
//! let sheets = papermux.file("storage/app/budget.xlsx").markdown().await?;
//! let slides = papermux
//!     .file("storage/app/objects/8f2c41")
//!     .format(InputFormat::Pptx)
//!     .markdown()
//!     .await?;
//! let rows = papermux
//!     .bytes(b"name,amount\nlamp wicks,4\n".as_slice(), InputFormat::Csv)
//!     .markdown()
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! Formatting and fidelity follow the engine, so output is not identical
//! across formats. AnyDoc does not detect damage to RTF or CSV text: a
//! damaged file in those formats can yield partial Markdown rather than
//! [`PaperMuxError::InvalidDocument`].
//!
//! # Failures
//!
//! A format hint is checked against the content before parsing. Content that
//! contradicts it, such as a PDF named `report.docx` or a workbook named
//! `slides.pptx`, fails with [`PaperMuxError::InvalidInput`]. A damaged,
//! incomplete or encrypted document in a supported format fails with
//! [`PaperMuxError::InvalidDocument`].
//!
//! Only a PDF's text layer is extracted. When AnyDoc reports that pages are
//! scanned or image-only, extraction fails with [`PaperMuxError::NeedsOcr`]
//! naming them, rather than returning Markdown that silently omits them.
//! AnyDoc can report other pages without text, such as blank pages, the same
//! way. PaperMux does not retry, switch drivers or run OCR in response:
//!
//! ```no_run
//! # use papermux_laravel::{PaperMux, PaperMuxError};
//! # async fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
//! match papermux.file("storage/app/permit.pdf").markdown().await {
//!     Ok(markdown) => println!("{markdown}"),
//!     Err(PaperMuxError::NeedsOcr { pages, page_count }) => {
//!         println!("{} of {page_count} pages are scanned", pages.len());
//!     }
//!     Err(error) => return Err(error),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! LiteParse cannot tell a scanned PDF from a blank one. When it processes
//! every page and finds no text, extraction fails with
//! [`PaperMuxError::NoExtractableText`], which does not mean that OCR is
//! required. If any page has text, the Markdown contains that text and the
//! empty pages add nothing. A page that cannot be processed, or a PDF beyond
//! the engine's limit of 1,000 pages, fails with
//! [`PaperMuxError::ExtractionFailed`] instead of returning partial Markdown.
//!
//! [`Extraction::document`] follows the same rules, but keeps the empty pages
//! of a PDF that has text, so every [`Page`] has its original number. It
//! returns LiteParse's own layout: headings, table headers and reading order
//! are inferred from the page, and a cell that spans rows is not recognized.
//! A block without a reliable position has no [`BoundingBox`].
//!
//! # Deadlines
//!
//! The first poll of [`Extraction::markdown`] starts one monotonic deadline.
//! Building a request costs no time against it. Admission, waiting for a
//! slot, source reads, validation, parsing and result delivery share 60
//! seconds by default. Set [`PaperMuxConfig::timeout_seconds`] or
//! `PAPERMUX_TIMEOUT_SECONDS` to a positive whole number of seconds.
//! Invalid or unrepresentable settings fail at boot.
//!
//! [`PaperMuxError::Timeout`] (HTTP 504) ends the caller's wait. A full
//! queue returns [`PaperMuxError::Overloaded`] (HTTP 503) immediately.
//! An expired waiter leaves the queue without reading its source. A read
//! or parser already running may keep consuming CPU, memory and its slot
//! until it finishes or unwinds. PaperMux discards late results and never
//! retries automatically because a retry could overlap the original work.
//! An in-process timeout cannot guarantee cancellation. Hard termination
//! would require process isolation.
//!
//! # Capacity
//!
//! Extraction is CPU- and memory-heavy, so each driver has a fixed number of
//! extraction slots per process, and only that many of its extractions run
//! at once:
//!
//! | Driver | Slots | Setting |
//! |---|---|---|
//! | `anydoc` | 2 | `PAPERMUX_ANYDOC_SLOTS` ([`PaperMuxConfig::anydoc_slots`]) |
//! | `liteparse` | 1 | None: fixed |
//! | Each custom driver | 1 | [`PaperMuxConfig::driver_slots`], by driver name |
//!
//! Each driver's pool is independent, so a busy driver never holds up
//! another. Every handler, job and command shares the application's pools,
//! however the service is injected, resolved or cloned. Markdown and
//! structured extractions with the same driver share its slots.
//!
//! If a process runs several applications, each has its own pools for AnyDoc
//! and custom drivers. LiteParse is different: its one slot, and the line for
//! it, belong to the whole process. An application's waiting limit then
//! applies to its own requests, counting everyone in that line: a request is
//! rejected if as many requests as its application allows already wait,
//! whichever application they came from.
//!
//! A request that finds every slot busy waits for one, behind requests that
//! arrived earlier. Up to 16 requests wait per driver (`PAPERMUX_MAX_WAITING`,
//! [`PaperMuxConfig::max_waiting`]); beyond that a request fails at once with
//! [`PaperMuxError::Overloaded`]. Configure them in Rust or the environment:
//!
//! ```no_run
//! use laravel::Application;
//! use papermux_laravel::PaperMuxConfig;
//!
//! Application::configure().with_config(|config, _| {
//!     let papermux = config.section_mut::<PaperMuxConfig>();
//!     papermux.anydoc_slots = 4;
//!     papermux.driver_slots.insert("scanner".into(), 2);
//!     papermux.max_waiting = 8;
//! });
//! ```
//!
//! A slot count of zero, or slots for a name that is not a registered custom
//! driver, stops the application from booting with
//! [`PaperMuxError::InvalidConfiguration`]. A waiting limit of zero rejects
//! every request that finds the slots busy.
//!
//! A request's slot is reserved before its source is read, so waiting
//! requests hold no document in memory, and an overloaded request reads
//! nothing and runs no parser. PaperMux never retries it. Decide how to
//! respond, for example by asking the client to try again:
//!
//! ```no_run
//! # use papermux_laravel::{PaperMux, PaperMuxError};
//! # async fn example(papermux: &PaperMux) -> laravel::Result<String> {
//! match papermux.file("storage/app/report.pdf").markdown().await {
//!     Ok(markdown) => Ok(markdown),
//!     Err(PaperMuxError::Timeout) => Ok("Extraction timed out. Check the document before resubmitting.".to_owned()),
//!     Err(PaperMuxError::Overloaded) => Ok("Busy, try again in a minute.".to_owned()),
//!     Err(error) => Err(error.into()),
//! }
//! # }
//! ```
//!
//! A waiting request that is dropped, for example because its client
//! disconnected, leaves the line at once without ever starting, and the
//! requests behind it keep their order. Once an extraction has started,
//! though, its slot belongs to the work, not the caller: a parser cannot be
//! stopped partway, so if the caller stops waiting, the parser keeps its slot
//! until it finishes or unwinds, and its result is discarded. The next
//! request starts only then, so abandoned work never runs alongside more
//! extractions than the configured limit.
//!
//! Slots bound how many documents are parsed at once, not how much memory
//! each parse uses: together with the input size limit they make memory use
//! predictable, not isolated. One large or hostile document can still
//! exhaust the process.
//!
//! # Panics
//!
//! An unwinding panic while a driver extracts a document, built-in or
//! registered, ends that extraction with [`PaperMuxError::ParserPanicked`]
//! instead of unwinding into the handler, job or command. The application keeps serving, and later
//! extractions, including with the same driver, run as usual. Handle it like
//! any other failure:
//!
//! ```no_run
//! use laravel::container::Inject;
//! use papermux_laravel::{PaperMux, PaperMuxError};
//!
//! async fn import(papermux: Inject<PaperMux>) -> laravel::Result<String> {
//!     match papermux.file("storage/app/import.docx").markdown().await {
//!         Ok(markdown) => Ok(markdown),
//!         Err(PaperMuxError::ParserPanicked) => {
//!             Ok("This document could not be processed. Try another file.".to_owned())
//!         }
//!         Err(error) => Err(error.into()),
//!     }
//! }
//! ```
//!
//! Returned with `?`, it responds with a `500` that Laravel reports as a
//! failure, showing "Server Error" outside debug mode.
//!
//! The boundary is narrow: it covers each poll of the driver's
//! [`markdown`](Driver::markdown) future. A panic in the application's own
//! code, in the strict fake, in a driver's [`supports`](Driver::supports) or
//! [`validate`](Driver::validate), or while a driver's state is dropped
//! unwinds as usual. A panic on a blocking thread reaches the boundary only
//! if the driver resumes it, as the built-in driver does; see
//! [`Driver`](Driver#panics).
//!
//! What PaperMux guarantees, and what it cannot:
//!
//! - PaperMux discards the panic's payload unread. `ParserPanicked` carries
//!   no fields and no source, so neither the error nor anything PaperMux
//!   reports, renders or formats with `Debug` shows a message, credential or
//!   document content the payload contained.
//! - PaperMux never installs, replaces or suspends the application's panic
//!   hook. Rust runs that hook when the panic happens, before PaperMux
//!   recovers, and the default hook prints the payload to standard error.
//!   Whatever the hook, or an engine's own logging, writes is outside
//!   PaperMux's control.
//! - Catching a panic is not a sandbox. A process abort, including a panic
//!   in a build with `panic = "abort"`, a stack overflow, a native crash in
//!   engine code, or memory exhaustion, ends the whole process. So does a
//!   panic while a panic is unwinding.
//!
//! Extraction runs in process, so it suits trusted or controlled documents.
//! Containing aborts and native crashes, or controlling everything an engine
//! writes, needs extraction in a separate process, which PaperMux does not
//! provide.
//!
//! # Testing
//!
//! Swap the service for a strict fake with [`PaperMux::fake`] and Laravel's
//! `app.swap`. Every handler, job and command that injects [`PaperMux`] then
//! gets the fake. It answers the extractions a test programs, records every
//! request for assertions, and never reads a source or runs an engine, so
//! tests need no documents, storage or native libraries:
//!
//! ```no_run
//! use laravel::container::Inject;
//! use laravel::testing::prelude::*;
//! use papermux_laravel::{ExpectedExtraction, InputFormat, PaperMux, PaperMuxError};
//!
//! async fn show_permit(papermux: Inject<PaperMux>) -> laravel::Result<String> {
//!     let permit = papermux.disk("documents", "permits/17.pdf").driver("scanner");
//!     match permit.markdown().await {
//!         Ok(markdown) => Ok(markdown),
//!         Err(PaperMuxError::NeedsOcr { .. }) => Ok("Upload a PDF with text.".to_owned()),
//!         Err(error) => Err(error.into()),
//!     }
//! }
//!
//! # fn create() -> Application { unimplemented!() }
//! #[laravel::test(app = create)]
//! async fn a_scanned_permit_asks_for_a_pdf_with_text(app: Application) {
//!     let papermux = app.swap(PaperMux::fake());
//!     papermux.with_driver("scanner", [InputFormat::Pdf]).fails(
//!         ExpectedExtraction::disk("documents", "permits/17.pdf").driver("scanner"),
//!         PaperMuxError::NeedsOcr { pages: vec![1], page_count: 1 },
//!     );
//!
//!     app.get("/permits/17").await.assert_ok().assert_see("Upload a PDF with text.");
//!
//!     papermux
//!         .assert_extracted(ExpectedExtraction::disk("documents", "permits/17.pdf").driver("scanner"))
//!         .assert_extracted_count(1);
//! }
//! # fn main() {}
//! ```
//!
//! The fake is strict:
//!
//! - Each [`returns`](PaperMux::returns), [`returns_document`](PaperMux::returns_document) or [`fails`](PaperMux::fails)
//!   answers one extraction that matches its [`ExpectedExtraction`] exactly:
//!   capability, source, driver, format hint, input size limit and options.
//!   Use `returns_document(expected, document)` for structured results and
//!   `expected.document()` for structured failures and assertions. Other
//!   expectations default to Markdown.
//! - An extraction that matches nothing programmed panics, explaining how it
//!   differs from what is programmed. It never returns empty Markdown.
//! - [`assert_all_extracted`](PaperMux::assert_all_extracted) fails if a
//!   programmed extraction was never requested or an unexpected one was. A
//!   fake dropped in either state fails the test too, even if the application
//!   swallowed the failure.
//!
//! Before matching, the fake rejects a request the way a real service would
//! before reading anything: an undeclared driver with
//! [`PaperMuxError::UnknownDriver`], and a format that does not resolve or that
//! the driver does not support with [`PaperMuxError::UnsupportedFormat`] or
//! [`PaperMuxError::InvalidInput`]. Configure capabilities with
//! [`supporting`](PaperMux::supporting) and
//! [`with_driver`](PaperMux::with_driver). Discovery answers from them and
//! is never recorded. The default fake offers both operations; limit structured
//! support with [`supporting_documents`](PaperMux::supporting_documents).
//! Use [`with_document_driver`](PaperMux::with_document_driver) instead of
//! `with_driver` for a named driver that also offers structured extraction.
//! A supported format without that operation yields [`PaperMuxError::UnsupportedCapability`].
//!
//! A fake has no drivers or configuration of its own, so three things differ
//! from a real service:
//!
//! - It cannot check that options are the selected driver's type or values.
//!   Program a rejection with [`fails`](PaperMux::fails) and
//!   [`PaperMuxError::InvalidOptions`].
//! - Its input size limit is [`PaperMux::DEFAULT_INPUT_SIZE_LIMIT`], not the
//!   application's configured limit.
//! - It knows a driver by name only once
//!   `with_driver` or `with_document_driver` declares it. That includes an
//!   application's default driver when an extraction names it explicitly,
//!   which the fake records as a named driver, not the default.
//!
//! Each fake records only its own requests, so applications and tests running
//! at the same time never see each other's. Diagnostics show the source's kind,
//! the driver, the format hint, the limit and the options' type, never a path,
//! key, upload name, document byte, Markdown or option value.
//!
//! `#[laravel::test(app = ..)]` boots the application before the test runs,
//! and booting builds the real service, checking its configuration. A build
//! without a usable default driver, such as one with no default features and
//! no custom drivers, therefore swaps the fake in its test factory, before
//! boot, and tests program it through `resolve`:
//!
//! ```no_run
//! # use laravel::testing::prelude::*;
//! # use papermux_laravel::{ExpectedExtraction, PaperMux};
//! # fn configure() -> laravel::foundation::ApplicationBuilder { unimplemented!() }
//! fn create() -> Application {
//!     let app = configure().create();
//!     app.swap(PaperMux::fake());
//!     app
//! }
//!
//! #[laravel::test(app = create)]
//! async fn imports_the_report(app: Application) {
//!     let papermux = app.resolve::<PaperMux>().await;
//!     papermux.returns(ExpectedExtraction::file("storage/app/q3.docx"), "# Q3");
//!     // ...
//! }
//! # fn main() {}
//! ```
//!
//! An application that is not faked is still checked when it boots. A fake
//! only shows how the application handles PaperMux's outcomes, never that a
//! real engine extracts a document correctly.

#[cfg(feature = "anydoc")]
mod anydoc;
mod capability;
mod config;
mod document;
mod driver;
mod error;
mod extraction;
mod fake;
mod format;
#[cfg(feature = "liteparse")]
mod liteparse;
mod options;
mod pool;
mod provider;
mod source;

pub use capability::Capability;
pub use config::PaperMuxConfig;
pub use document::{Block, BlockKind, BoundingBox, Cell, Content, Document, Page, Row, Table};
pub use driver::{DocumentDriver, Driver, Drivers, Input, RegistersDrivers};
pub use error::{ConfigurationProblem, InvalidInputReason, OptionsProblem, PaperMuxError};
pub use extraction::{Extraction, PaperMux};
pub use fake::ExpectedExtraction;
pub use format::InputFormat;
pub use provider::PaperMuxServiceProvider;
