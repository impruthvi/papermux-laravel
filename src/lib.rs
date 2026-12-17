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

mod error;
mod extraction;
mod provider;

pub use error::PaperMuxError;
pub use extraction::{Extraction, PaperMux};
pub use provider::PaperMuxServiceProvider;
