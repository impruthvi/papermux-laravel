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
