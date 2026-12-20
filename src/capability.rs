/// An extraction operation a driver offers for a given input format.
///
/// Markdown is the one capability every driver offers, though not
/// necessarily for every [`InputFormat`](crate::InputFormat). Ask
/// [`PaperMux::supports`](crate::PaperMux::supports) before offering a
/// choice to a user; an extraction PaperMux knows is unsupported is
/// rejected before the source is read or a parser runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Capability {
    /// Extraction as Markdown, with [`Extraction::markdown`](crate::Extraction::markdown).
    Markdown,
    /// Structured extraction with [`Extraction::document`](crate::Extraction::document).
    Document,
}
