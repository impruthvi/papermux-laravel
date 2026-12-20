use std::path::Path;

use crate::PaperMuxError;

/// The kind of document supplied, regardless of its source.
///
/// A format is a hint, not proof: PaperMux rejects a document whose content
/// detectably contradicts it, but does not identify arbitrary content.
///
/// A file's format is inferred from the extension each variant names,
/// matched case-insensitively. Related extensions, such as macro-enabled
/// `.docm` or binary `.xlsb` workbooks, are not inferred or advertised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InputFormat {
    /// WordprocessingML document (`.docx`).
    Docx,
    /// Binary Word 97-2003 document (`.doc`).
    Doc,
    /// OpenDocument Text (`.odt`).
    Odt,
    /// Rich Text Format (`.rtf`).
    Rtf,
    /// EPUB 2 or 3 publication (`.epub`).
    Epub,
    /// Portable Document Format (`.pdf`). Only the text layer is extracted:
    /// scanned or image-only pages fail with
    /// [`NeedsOcr`](crate::PaperMuxError::NeedsOcr).
    Pdf,
    /// SpreadsheetML workbook (`.xlsx`).
    Xlsx,
    /// Binary Excel 97-2003 workbook (`.xls`).
    Xls,
    /// OpenDocument Spreadsheet (`.ods`).
    Ods,
    /// Comma-separated values (`.csv`). Plain text carries no signature, so
    /// only content that opens with another format's signature is rejected
    /// as a mismatch.
    Csv,
    /// PresentationML presentation (`.pptx`).
    Pptx,
    /// Binary PowerPoint 97-2003 presentation (`.ppt`).
    Ppt,
    /// OpenDocument Presentation (`.odp`).
    Odp,
}

/// A container signature: what every document of a binary format starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signature {
    /// A ZIP local file header, shared by every package format.
    Zip,
    /// An OLE compound file header, shared by the binary Office formats.
    Ole,
    /// The `{\rtf` group that opens every RTF file.
    Rtf,
    /// The `%PDF-` header, which readers accept after up to 1 KiB of
    /// leading bytes.
    Pdf,
}

impl Signature {
    const ALL: [Self; 4] = [Self::Zip, Self::Ole, Self::Rtf, Self::Pdf];

    fn matches(self, bytes: &[u8]) -> bool {
        match self {
            Self::Zip => bytes.starts_with(b"PK\x03\x04"),
            Self::Ole => bytes.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]),
            Self::Rtf => bytes.starts_with(b"{\\rtf"),
            Self::Pdf => bytes[..bytes.len().min(1024)]
                .windows(5)
                .any(|window| window == b"%PDF-"),
        }
    }

    /// Whether the content opens with this signature, as opposed to merely
    /// containing it: a text format may mention `%PDF-` near its start.
    fn opens(self, bytes: &[u8]) -> bool {
        match self {
            Self::Pdf => bytes.starts_with(b"%PDF-"),
            _ => self.matches(bytes),
        }
    }
}

impl InputFormat {
    /// Every input format, in declaration order, for example to offer only
    /// the formats a driver supports:
    ///
    /// ```no_run
    /// # use papermux_laravel::{Capability, InputFormat, PaperMux};
    /// # fn example(papermux: &PaperMux) {
    /// let choices: Vec<InputFormat> = InputFormat::ALL
    ///     .iter()
    ///     .copied()
    ///     .filter(|&format| papermux.supports(format, Capability::Markdown))
    ///     .collect();
    /// # }
    /// ```
    ///
    /// Later releases may add formats, so do not rely on its length.
    pub const ALL: &'static [Self] = &[
        Self::Docx,
        Self::Doc,
        Self::Odt,
        Self::Rtf,
        Self::Epub,
        Self::Pdf,
        Self::Xlsx,
        Self::Xls,
        Self::Ods,
        Self::Csv,
        Self::Pptx,
        Self::Ppt,
        Self::Odp,
    ];

    /// The format a filename's extension names, matched case-insensitively,
    /// or `None` for a file without an extension.
    ///
    /// An extension that names no supported format is an error rather than
    /// a missing hint: guessing past it could select the wrong parser.
    pub(crate) fn from_path(path: &Path) -> Result<Option<Self>, PaperMuxError> {
        let Some(extension) = path.extension() else {
            return Ok(None);
        };
        let extension = extension
            .to_str()
            .ok_or(PaperMuxError::UnsupportedFormat)?
            .to_ascii_lowercase();
        Ok(Some(match extension.as_str() {
            "docx" => Self::Docx,
            "doc" => Self::Doc,
            "odt" => Self::Odt,
            "rtf" => Self::Rtf,
            "epub" => Self::Epub,
            "pdf" => Self::Pdf,
            "xlsx" => Self::Xlsx,
            "xls" => Self::Xls,
            "ods" => Self::Ods,
            "csv" => Self::Csv,
            "pptx" => Self::Pptx,
            "ppt" => Self::Ppt,
            "odp" => Self::Odp,
            _ => return Err(PaperMuxError::UnsupportedFormat),
        }))
    }

    /// Whether the format is plain text, which carries no signature and so
    /// cannot be identified from its content.
    #[cfg(feature = "anydoc")]
    pub(crate) fn is_plain_text(self) -> bool {
        self.signature().is_none()
    }

    /// The signature this format's content must carry, or `None` for a plain
    /// text format.
    fn signature(self) -> Option<Signature> {
        Some(match self {
            Self::Docx
            | Self::Odt
            | Self::Epub
            | Self::Xlsx
            | Self::Ods
            | Self::Pptx
            | Self::Odp => Signature::Zip,
            Self::Doc | Self::Xls | Self::Ppt => Signature::Ole,
            Self::Rtf => Signature::Rtf,
            Self::Pdf => Signature::Pdf,
            Self::Csv => return None,
        })
    }

    /// Whether the content detectably contradicts this format.
    ///
    /// Only container signatures are checked: a binary format must carry its
    /// own, and plain text must not open with any. A signature is necessary,
    /// not sufficient. Formats sharing a ZIP or OLE container are told apart
    /// by the driver, and content that passes may still be rejected by the
    /// parser.
    pub(crate) fn contradicted_by(self, bytes: &[u8]) -> bool {
        match self.signature() {
            Some(signature) => !signature.matches(bytes),
            None => Signature::ALL
                .iter()
                .any(|signature| signature.opens(bytes)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::InputFormat;

    #[test]
    fn all_lists_every_format_once_in_declaration_order() {
        // Exhaustive, so adding a variant fails to compile until it is
        // given a position here and in `ALL`.
        let position = |format| match format {
            InputFormat::Docx => 0,
            InputFormat::Doc => 1,
            InputFormat::Odt => 2,
            InputFormat::Rtf => 3,
            InputFormat::Epub => 4,
            InputFormat::Pdf => 5,
            InputFormat::Xlsx => 6,
            InputFormat::Xls => 7,
            InputFormat::Ods => 8,
            InputFormat::Csv => 9,
            InputFormat::Pptx => 10,
            InputFormat::Ppt => 11,
            InputFormat::Odp => 12,
        };

        let positions: Vec<usize> = InputFormat::ALL.iter().map(|&f| position(f)).collect();

        assert_eq!(positions, (0..13).collect::<Vec<_>>());
    }
}
