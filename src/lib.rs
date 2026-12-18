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
//! # Configuration
//!
//! The provider discovers the [`PaperMuxConfig`] section from the
//! environment:
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `PAPERMUX_DRIVER` | `anydoc` | The default driver, used by extractions that name none |
//! | `PAPERMUX_MAX_INPUT_BYTES` | 26214400 (25 MiB) | The application's input size limit |
//!
//! An application can also set them in Rust, after the environment is read:
//!
//! ```no_run
//! use laravel::Application;
//! use papermux_laravel::PaperMuxConfig;
//!
//! Application::configure().with_config(|config, _| {
//!     config.section_mut::<PaperMuxConfig>().max_input_bytes = 10 * 1024 * 1024;
//! });
//! ```
//!
//! The completed configuration is checked when the application boots, after
//! every service provider and the application have registered their drivers.
//! The application does not start if a registration is invalid, the limit is
//! zero, or the default driver is unknown or not compiled in. The boot error
//! is a [`PaperMuxError::InvalidConfiguration`] naming the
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
//!     async fn markdown(&self, input: Input) -> Result<String, PaperMuxError> {
//!         if input.format() != InputFormat::Csv {
//!             return Err(PaperMuxError::UnsupportedFormat);
//!         }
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
//! A driver receives an [`Input`]: the document's bytes, already read within
//! the input size limit, and its resolved [`InputFormat`], already checked
//! against the content's container signature. It never sees paths, uploads,
//! storage disks or limits. Each application has its own registry, built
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
//! disk.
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

#[cfg(feature = "anydoc")]
mod anydoc;
mod config;
mod driver;
mod error;
mod extraction;
mod format;
mod provider;
mod source;

pub use config::PaperMuxConfig;
pub use driver::{Driver, Drivers, Input, RegistersDrivers};
pub use error::{ConfigurationProblem, InvalidInputReason, PaperMuxError};
pub use extraction::{Extraction, PaperMux};
pub use format::InputFormat;
pub use provider::PaperMuxServiceProvider;
