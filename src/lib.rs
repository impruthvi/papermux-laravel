//! PaperMux for Laravel Rust: one API for extracting Markdown from documents.
//!
//! Register [`PaperMuxServiceProvider`] and inject [`PaperMux`] into a handler,
//! job or command:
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
//! Every extraction is limited to [`PaperMux::DEFAULT_INPUT_SIZE_LIMIT`]
//! source bytes, which a request may lower but not raise. The limit does not
//! bound decompression or parser memory.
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

mod driver;
mod error;
mod extraction;
mod format;
mod provider;
mod source;

pub use error::{InvalidInputReason, PaperMuxError};
pub use extraction::{Extraction, PaperMux};
pub use format::InputFormat;
pub use provider::PaperMuxServiceProvider;
