/// An extraction operation a driver offers for a given input format.
///
/// Markdown is the one capability every driver offers, though not
/// necessarily for every [`InputFormat`](crate::InputFormat). Ask
/// [`PaperMux::supports`](crate::PaperMux::supports) before offering a
/// choice to a user; an extraction PaperMux knows is unsupported is
/// rejected before the source is read or a parser runs.
///
/// Markdown is the only capability in this release. Since every driver
/// offers it, an extraction is only ever refused for its format, with
/// [`UnsupportedFormat`](crate::PaperMuxError::UnsupportedFormat). A
/// distinct error for an operation a driver does not offer arrives with the
/// first optional operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Capability {
    /// Extraction as Markdown, with [`Extraction::markdown`](crate::Extraction::markdown).
    Markdown,
}
