use std::path::Path;

const ZIP_LOCAL_FILE_HEADER: &[u8] = b"PK\x03\x04";

/// The kind of document supplied, regardless of its source.
///
/// A format is a hint, not proof: PaperMux rejects a document whose content
/// detectably contradicts it, but does not identify arbitrary content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum InputFormat {
    /// WordprocessingML (`.docx`).
    Docx,
}

impl InputFormat {
    /// The format a filename's extension names, matched case-insensitively.
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?;
        extension.eq_ignore_ascii_case("docx").then_some(Self::Docx)
    }

    /// Whether the content detectably contradicts this format.
    ///
    /// Only container signatures are checked: a DOCX is always a ZIP package.
    /// Content that passes may still be rejected by the parser.
    pub(crate) fn contradicted_by(self, bytes: &[u8]) -> bool {
        match self {
            Self::Docx => !bytes.starts_with(ZIP_LOCAL_FILE_HEADER),
        }
    }
}
