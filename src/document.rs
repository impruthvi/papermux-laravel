use std::fmt;

use serde::Serialize;

use crate::InputFormat;

/// Structured extraction in reading order. Serialization is not a storage schema.
#[derive(Clone, PartialEq, Serialize)]
pub struct Document {
    pub format: InputFormat,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    pub content: Content,
}

impl fmt::Debug for Document {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Document")
            .field("format", &self.format)
            .field("page_count", &self.page_count())
            .finish_non_exhaustive()
    }
}

impl Document {
    #[must_use]
    pub fn new(format: InputFormat, content: Content) -> Self {
        Self {
            format,
            title: None,
            author: None,
            subject: None,
            content,
        }
    }

    #[must_use]
    pub fn page_count(&self) -> Option<usize> {
        match &self.content {
            Content::Continuous(_) => None,
            Content::Paginated(pages) => Some(pages.len()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", content = "items", rename_all = "snake_case")]
pub enum Content {
    Continuous(Vec<Block>),
    Paginated(Vec<Page>),
}

/// One-based page in reading order, including pages without text.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Page {
    pub number: usize,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Block {
    pub kind: BlockKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounding_box: Option<BoundingBox>,
}

impl Block {
    #[must_use]
    pub fn new(kind: BlockKind) -> Self {
        Self {
            kind,
            bounding_box: None,
        }
    }
}

/// Text is plain, without Markdown formatting.
#[derive(Clone, PartialEq, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
#[non_exhaustive]
pub enum BlockKind {
    Heading {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        level: Option<u8>,
    },
    Paragraph(String),
    List {
        ordered: bool,
        items: Vec<String>,
    },
    Table(Table),
    /// Readable content without a more specific classification.
    Text(String),
}

impl fmt::Debug for BlockKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Heading { .. } => "Heading { .. }",
            Self::Paragraph(_) => "Paragraph(..)",
            Self::List { .. } => "List { .. }",
            Self::Table(_) => "Table(..)",
            Self::Text(_) => "Text(..)",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Table {
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    pub cells: Vec<Cell>,
}

/// A merged cell appears once, at its origin. Unknown header status is absent.
#[derive(Clone, PartialEq, Serialize)]
pub struct Cell {
    pub text: String,
    pub row_span: usize,
    pub column_span: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_header: Option<bool>,
}

impl fmt::Debug for Cell {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Cell")
            .field("row_span", &self.row_span)
            .field("column_span", &self.column_span)
            .field("is_header", &self.is_header)
            .finish_non_exhaustive()
    }
}

/// Fractions of page width and height, measured from the top left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct BoundingBox {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl BoundingBox {
    /// Omits non-finite or out-of-page positions.
    #[must_use]
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Option<Self> {
        (x >= 0.0
            && y >= 0.0
            && width >= 0.0
            && height >= 0.0
            && x + width <= 1.0
            && y + height <= 1.0)
            .then_some(Self {
                x,
                y,
                width,
                height,
            })
    }
    #[must_use]
    pub fn x(self) -> f64 {
        self.x
    }
    #[must_use]
    pub fn y(self) -> f64 {
        self.y
    }
    #[must_use]
    pub fn width(self) -> f64 {
        self.width
    }
    #[must_use]
    pub fn height(self) -> f64 {
        self.height
    }
}
