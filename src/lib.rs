//! PaperMux for Laravel Rust: one API for extracting Markdown and structured
//! documents across engines.
//!
//! This version needs Laravel Rust 0.7. Applications on Laravel Rust 0.4 should
//! stay on PaperMux 0.1.0 until they upgrade the framework; see the
//! [upgrade guide](https://github.com/impruthvi/papermux-laravel/blob/main/UPGRADE.md).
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
//! another driver for the configured one. A LiteParse default must also be able
//! to load PDFium; see [when PDFium is checked](#when-pdfium-is-checked).
//!
//! # Drivers
//!
//! A driver adapts an engine to PaperMux. The `anydoc` feature, enabled by
//! default, registers the built-in `anydoc` driver, and the optional
//! `liteparse` feature the built-in [`liteparse` driver](#liteparse-and-pdfium).
//! Both names are reserved, even in builds without the feature. Applications and packages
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
//! [Structured documents](#structured-documents) are optional. The built-in
//! drivers offer:
//!
//! | Driver | Format | [`Capability::Markdown`] | [`Capability::Document`] |
//! |---|---|---|---|
//! | `anydoc` | Every [`InputFormat`] except PDF | Yes | Yes, continuous |
//! | `anydoc` | PDF | Yes | No: [`PaperMuxError::UnsupportedCapability`] |
//! | `liteparse` | PDF | Yes | Yes, paginated |
//! | `liteparse` | Every other format | No: [`PaperMuxError::UnsupportedFormat`] | No: [`PaperMuxError::UnsupportedFormat`] |
//!
//! Ask before offering a choice to a user or accepting a document:
//!
//! ```
//! # #[cfg(not(feature = "anydoc"))]
//! # fn main() {}
//! # #[cfg(feature = "anydoc")]
//! # #[tokio::main]
//! # async fn main() -> laravel::Result<()> {
//! # let app = laravel::Application::configure()
//! #     .with_env("PAPERMUX_DRIVER", "anydoc")
//! #     .with_providers(|providers| { providers.add(papermux_laravel::PaperMuxServiceProvider); })
//! #     .create();
//! # app.boot().await?;
//! # app.scope(async || {
//! # let papermux = laravel::resolve::<papermux_laravel::PaperMux>().await?;
//! use papermux_laravel::{Capability, InputFormat};
//!
//! // The default driver, here `anydoc`.
//! assert!(papermux.supports(InputFormat::Pdf, Capability::Markdown));
//! assert!(!papermux.supports(InputFormat::Pdf, Capability::Document));
//!
//! // A driver an extraction would select by name.
//! # #[cfg(feature = "liteparse")]
//! assert!(papermux.driver_supports("liteparse", InputFormat::Pdf, Capability::Document)?);
//! assert!(papermux.driver_supports("typo", InputFormat::Pdf, Capability::Document).is_err());
//!
//! // Every format the default driver returns as a structured document.
//! let formats: Vec<InputFormat> = InputFormat::ALL
//!     .iter()
//!     .copied()
//!     .filter(|&format| papermux.supports(format, Capability::Document))
//!     .collect();
//! assert_eq!(formats.len(), InputFormat::ALL.len() - 1);
//! # laravel::Result::Ok(())
//! # }).await
//! # }
//! ```
//!
//! Discovery reads no document, runs no parser and does not load PDFium. It
//! asks each driver's own declarations, [`Driver::supports`] and
//! [`DocumentDriver::supports_document`], the same ones every extraction is
//! checked against. An extraction PaperMux reports unsupported therefore fails
//! before its source is read: with [`PaperMuxError::UnsupportedFormat`] if the
//! driver does not read the format at all, or
//! [`PaperMuxError::UnsupportedCapability`] if it reads the format but does not
//! offer the operation. Support is about the format, not a particular document,
//! which can still be damaged.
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
//! built-in drivers take none.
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
//! papermux-laravel = { git = "https://github.com/impruthvi/papermux-laravel", default-features = false }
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
//! ## Structured documents from custom drivers
//!
//! [`Drivers::add`] registers a driver for Markdown only. To offer structured
//! documents too, implement [`DocumentDriver`] and register the driver with
//! [`Drivers::add_document_driver`]:
//!
//! ```
//! use papermux_laravel::{
//!     Block, BlockKind, Content, Document, DocumentDriver, Driver, Input, InputFormat,
//!     PaperMuxError, PaperMuxServiceProvider, RegistersDrivers,
//! };
//!
//! struct CsvLines;
//!
//! impl CsvLines {
//!     fn lines(input: &Input) -> Result<Vec<String>, PaperMuxError> {
//!         let text = std::str::from_utf8(input.bytes())
//!             .map_err(|_| PaperMuxError::InvalidDocument)?;
//!         Ok(text.lines().map(str::to_owned).collect())
//!     }
//! }
//!
//! impl Driver for CsvLines {
//!     type Options = ();
//!
//!     fn supports(&self, format: InputFormat) -> bool {
//!         format == InputFormat::Csv
//!     }
//!
//!     async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
//!         Ok(Self::lines(&input)?.iter().map(|line| format!("- {line}\n")).collect())
//!     }
//! }
//!
//! impl DocumentDriver for CsvLines {
//!     fn supports_document(&self, format: InputFormat) -> bool {
//!         format == InputFormat::Csv
//!     }
//!
//!     async fn document(&self, input: Input, (): &()) -> Result<Document, PaperMuxError> {
//!         let list = BlockKind::List { ordered: false, items: Self::lines(&input)? };
//!         Ok(Document::new(input.format(), Content::Continuous(vec![Block::new(list)])))
//!     }
//! }
//!
//! # #[tokio::main]
//! # async fn main() -> laravel::Result<()> {
//! let app = laravel::Application::configure()
//!     .with_env("PAPERMUX_DRIVER", "csv-lines")
//!     .with_providers(|providers| {
//!         providers.add(PaperMuxServiceProvider);
//!     })
//!     .with_services(|app| {
//!         app.papermux_drivers().add_document_driver("csv-lines", CsvLines);
//!     })
//!     .create();
//! # app.boot().await?;
//! # app.scope(async || {
//! # let papermux = laravel::resolve::<papermux_laravel::PaperMux>().await?;
//! # let document = papermux.bytes(b"a\nb".to_vec(), InputFormat::Csv).document().await?;
//! # assert_eq!(document.page_count(), None);
//! # laravel::Result::Ok(())
//! # }).await
//! # }
//! ```
//!
//! Both operations take the same options and share the driver's slots.
//! [`DocumentDriver::supports_document`] is asked only about formats that
//! [`Driver::supports`] accepts. PaperMux sets [`Document::format`] to the
//! resolved format. If the driver returns pages, they must be numbered from 1
//! without gaps, or the extraction fails with
//! [`PaperMuxError::ExtractionFailed`].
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
//! damaged file in those formats can yield partial output rather than
//! [`PaperMuxError::InvalidDocument`].
//!
//! # Structured documents
//!
//! [`Extraction::document`] returns a [`Document`]: typed headings, paragraphs,
//! lists and tables in reading order, instead of Markdown to parse again.
//!
//! ```
//! # #[cfg(not(feature = "anydoc"))]
//! # fn main() {}
//! # #[cfg(feature = "anydoc")]
//! # #[tokio::main]
//! # async fn main() -> laravel::Result<()> {
//! # let app = laravel::Application::configure()
//! #     .with_env("PAPERMUX_DRIVER", "anydoc")
//! #     .with_providers(|providers| { providers.add(papermux_laravel::PaperMuxServiceProvider); })
//! #     .create();
//! # app.boot().await?;
//! # app.scope(async || {
//! # let papermux = laravel::resolve::<papermux_laravel::PaperMux>().await?;
//! use papermux_laravel::{BlockKind, Content, InputFormat};
//!
//! let request = papermux.bytes(b"Port,Count\nBay,3\n".to_vec(), InputFormat::Csv);
//! let markdown = request.clone().markdown().await?;
//! assert!(markdown.contains("Bay"));
//!
//! let document = request.document().await?;
//! let blocks = match &document.content {
//!     Content::Continuous(blocks) => blocks.iter().collect::<Vec<_>>(),
//!     Content::Paginated(pages) => pages.iter().flat_map(|page| &page.blocks).collect(),
//! };
//! for block in blocks {
//!     match &block.kind {
//!         BlockKind::Heading { text, level } => println!("{level:?} {text}"),
//!         BlockKind::Paragraph(text) | BlockKind::Text(text) => println!("{text}"),
//!         BlockKind::List { items, .. } => println!("{} items", items.len()),
//!         BlockKind::Table(table) => assert_eq!(table.rows[1].cells[0].text, "Bay"),
//!         _ => {} // Later versions can add kinds.
//!     }
//! }
//! # laravel::Result::Ok(())
//! # }).await
//! # }
//! ```
//!
//! The two operations are independent. PaperMux keeps no result, so asking for
//! both, as here, reads the source and parses the document twice, and each
//! takes its own turn for a slot with its own deadline.
//!
//! ## Pages or continuous content
//!
//! [`Content::Paginated`] has one [`Page`] for every page of the document,
//! numbered from 1 and including pages without text, so a page number always
//! refers to the original document. LiteParse returns PDFs this way.
//!
//! [`Content::Continuous`] is one sequence of blocks without pages, and
//! [`Document::page_count`] is then `None`. AnyDoc returns every format this
//! way, including slides and sheets, which PaperMux does not present as pages.
//!
//! ## Positions
//!
//! A [`BoundingBox`] gives a block's place on its page as fractions of the
//! page's width and height, from 0 to 1, measured from the top left corner of
//! the page as displayed. Multiply by the size at which you show the page.
//!
//! Positions are optional. AnyDoc has none. LiteParse has them for most blocks,
//! but not where the position is unreliable, such as for paragraphs in a
//! monospaced font or text that lies mostly outside the page.
//!
//! ## Tables
//!
//! A merged [`Cell`] appears once, where it starts, with its
//! [`row_span`](Cell::row_span) and [`column_span`](Cell::column_span). Rows can
//! therefore hold fewer cells than the table has columns.
//! [`is_header`](Cell::is_header) is `None` if the engine did not find any
//! header row, which is not the same as `Some(false)`. Both engines can guess
//! which rows are headers.
//!
//! AnyDoc takes both spans from the file. LiteParse infers tables from the
//! page. It recognizes cells that span columns only where the table's rules
//! show them, and never cells that span rows: those appear as one cell with
//! empty cells below it.
//!
//! ## What is lost
//!
//! All text is plain. Neither driver keeps emphasis, colours, link targets,
//! images or formulas as such.
//!
//! - **AnyDoc** keeps the text of links and the alternative text of images. It
//!   flattens nested lists and the contents of cells into text, and puts
//!   footnotes after the body without marking where they were referenced. It
//!   returns no title, author or subject.
//! - **LiteParse** infers headings, their levels, lists, header rows and reading
//!   order from the layout, so check them on your own documents. It drops list
//!   nesting and original item numbers, and joins adjacent lists of the same
//!   kind. A word hyphenated across lines in a monospaced font stays split.
//!   Text beside the layout, such as a sideways note, becomes
//!   [`BlockKind::Text`]; LiteParse's Markdown leaves it out. The title, author
//!   and subject come from the PDF's Info dictionary, not from its XMP metadata.
//!
//! ## Serialization
//!
//! A [`Document`] implements `serde::Serialize`, with snake_case names and
//! enums as `type` and `value` or `items`. Values that are not known are left
//! out:
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use papermux_laravel::{Block, BlockKind, BoundingBox, Content, Document, InputFormat, Page};
//!
//! let mut block = Block::new(BlockKind::Paragraph("Low water at noon.".into()));
//! block.bounding_box = BoundingBox::new(0.125, 0.25, 0.5, 0.0625);
//! let page = Page { number: 1, blocks: vec![block] };
//! let document = Document::new(InputFormat::Pdf, Content::Paginated(vec![page]));
//!
//! assert_eq!(
//!     serde_json::to_value(&document)?,
//!     serde_json::json!({
//!         "format": "pdf",
//!         "content": {"type": "paginated", "items": [{
//!             "number": 1,
//!             "blocks": [{
//!                 "kind": {"type": "paragraph", "value": "Low water at noon."},
//!                 "bounding_box": {"x": 0.125, "y": 0.25, "width": 0.5, "height": 0.0625},
//!             }],
//!         }]},
//!     })
//! );
//! # Ok(())
//! # }
//! ```
//!
//! Use it for responses, not as a storage format. There is no `Deserialize`,
//! and the shape can change with PaperMux's version. To keep extracted content,
//! map it to a type of your own. `Debug` output omits the text and metadata.
//!
//! # Failures
//!
//! A format hint is checked against the content before parsing. Content that
//! contradicts it, such as a PDF named `report.docx` or a workbook named
//! `slides.pptx`, fails with [`PaperMuxError::InvalidInput`]. A damaged,
//! incomplete or encrypted document in a supported format fails with
//! [`PaperMuxError::InvalidDocument`].
//!
//! ## PDFs without text
//!
//! Both drivers read only a PDF's text layer, and neither runs OCR. They
//! report missing text differently, because the engines know different things:
//!
//! | PDF | `anydoc` | `liteparse` |
//! |---|---|---|
//! | No page has text | [`NeedsOcr`](PaperMuxError::NeedsOcr) | [`NoExtractableText`](PaperMuxError::NoExtractableText) |
//! | Mixed: some pages have text | [`NeedsOcr`](PaperMuxError::NeedsOcr) for the pages AnyDoc flags | The text; a document keeps the empty pages |
//!
//! [`PaperMuxError::NeedsOcr`] names the pages that AnyDoc reports as scanned
//! or image-only, instead of returning Markdown that silently omits them.
//! AnyDoc can report other pages without text, such as blank pages, the same
//! way. For a PDF without text in which it flags no page, it fails with
//! [`PaperMuxError::ExtractionFailed`].
//!
//! [`PaperMuxError::NoExtractableText`] means that LiteParse processed every
//! page and found no text. It cannot tell a scan from a blank document, so this
//! does not mean that OCR would help. LiteParse also does not report which
//! pages of a mixed PDF are scans: in a document they are pages without
//! blocks, and Markdown does not show them at all.
//!
//! ```no_run
//! # use papermux_laravel::{PaperMux, PaperMuxError};
//! # async fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
//! match papermux.file("storage/app/permit.pdf").markdown().await {
//!     Ok(markdown) => println!("{markdown}"),
//!     Err(PaperMuxError::NeedsOcr { pages, page_count }) => {
//!         println!("{} of {page_count} pages need OCR", pages.len());
//!     }
//!     Err(PaperMuxError::NoExtractableText) => println!("Blank or scanned."),
//!     Err(error) => return Err(error),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! PaperMux does not retry, switch drivers or run OCR in response to these or
//! any other failure. To try another driver, name it in a second extraction.
//!
//! ## Incomplete results
//!
//! PaperMux does not return part of a document when it knows that something is
//! missing. With LiteParse, a page that cannot be processed, or a PDF beyond
//! the engine's limit of 1,000 pages, fails the whole extraction with
//! [`PaperMuxError::ExtractionFailed`], for Markdown and documents alike.
//!
//! Some damage is invisible to the engines. PDFium trusts the page count that a
//! PDF declares, so pages missing from a damaged count are not noticed, and it
//! reads a page whose content is missing as an empty page. The same is true of
//! damaged [RTF and CSV](#supported-formats).
//!
//! # Deadlines
//!
//! The first poll of [`Extraction::markdown`] or [`Extraction::document`]
//! starts one monotonic deadline.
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
//! until it finishes or unwinds: the parser is ordinary code on a thread of the
//! same process, native code in PDFium's case, and Rust has no safe way to stop
//! it. PaperMux discards late results and never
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
//! whichever application they came from. With limits of 2 and 16, for example,
//! two waiting requests from either application are enough to reject the next
//! one from the first, while the second can still add 14.
//!
//! One slot means that LiteParse extracts one document at a time in each
//! process, and that a slow PDF delays the ones behind it. Run more processes to
//! extract more at once.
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
//! [`markdown`](Driver::markdown) or [`document`](DocumentDriver::document)
//! future. A panic in the application's own
//! code, in the strict fake, in a driver's [`supports`](Driver::supports) or
//! [`validate`](Driver::validate), or while a driver's state is dropped
//! unwinds as usual. A panic on a blocking thread reaches the boundary only
//! if the driver resumes it, as the built-in drivers do; see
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
//! Structured documents work the same way. A document is an ordinary value, so
//! a test can build the one it needs:
//!
//! ```
//! # #[tokio::main]
//! # async fn main() -> Result<(), papermux_laravel::PaperMuxError> {
//! use papermux_laravel::{
//!     Block, BlockKind, Content, Document, ExpectedExtraction, InputFormat, Page, PaperMux,
//!     PaperMuxError,
//! };
//!
//! let papermux = PaperMux::fake();
//! papermux.with_document_driver("liteparse", [InputFormat::Pdf], [InputFormat::Pdf]);
//!
//! let permit = ExpectedExtraction::file("permit.pdf").driver("liteparse").document();
//! let blocks = vec![Block::new(BlockKind::Paragraph("Berth 4".into()))];
//! let pages = vec![Page { number: 1, blocks }];
//! papermux
//!     .returns_document(permit.clone(), Document::new(InputFormat::Pdf, Content::Paginated(pages)))
//!     .fails(permit.clone(), PaperMuxError::NoExtractableText);
//!
//! // The application's code would make these calls.
//! let request = papermux.file("permit.pdf").driver("liteparse");
//! assert_eq!(request.clone().document().await?.page_count(), Some(1));
//! assert!(matches!(request.document().await, Err(PaperMuxError::NoExtractableText)));
//!
//! papermux.assert_extracted(permit).assert_extracted_count(2).assert_all_extracted();
//! # Ok(())
//! # }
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
//! real engine extracts a document correctly or that PDFium is installed.
//!
#![doc = include_str!("../LITEPARSE.md")]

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
