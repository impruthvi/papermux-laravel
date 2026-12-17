<img src="assets/icon.svg" width="64" height="64" alt="">

# PaperMux for Laravel Rust

One API for extracting Markdown from documents in [Laravel Rust](https://laravel.com/rust) applications. The default `anydoc` feature calls the [AnyDoc](https://github.com/firecrawl/anydoc) library in process, so no command-line tools, native libraries or remote services are needed.

> Early development. Requires Rust 1.99 and Laravel Rust 0.4.

## Usage

Register the service provider:

```rust
use laravel::Application;

Application::configure()
    .with_providers(|providers| {
        providers.add(papermux_laravel::PaperMuxServiceProvider);
    })
```

Inject `PaperMux` and request Markdown:

```rust
use laravel::container::Inject;
use papermux_laravel::PaperMux;

pub async fn report(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux.file("storage/app/report.docx").markdown().await?)
}
```

### Supported formats

The default AnyDoc driver extracts Markdown from these formats, each tested with a real document:

| Family | `InputFormat` (extension) | Markdown |
|---|---|---|
| Word processing | `Docx`, `Doc`, `Odt` | Headings, emphasis, lists, tables |
| Rich text | `Rtf` | Emphasis, lists, tables |
| Spreadsheets | `Xlsx`, `Xls`, `Ods`, `Csv` | One table per sheet, under the sheet's name |
| Presentations | `Pptx`, `Ppt`, `Odp` | Slide text and bullet lists, in slide order |
| Publications | `Epub` | Chapters in reading order |
| PDF | `Pdf` (text layer only) | Headings, emphasis, lists and tables where the layout shows them |

Each variant's extension is its lowercase name (`.docx`, `.xls`, `.pdf` and so on), matched case-insensitively. Any other extension, including relatives such as `.docm` or `.xlsb`, fails with `PaperMuxError::UnsupportedFormat` before the file is opened.

```rust
let sheets = papermux.file("storage/app/budget.xlsx").markdown().await?;
let book = papermux.file("storage/app/almanac.EPUB").markdown().await?;
let rows = papermux.bytes(csv_bytes, InputFormat::Csv).markdown().await?;
```

Output follows the engine, so formatting differs between formats. AnyDoc does not detect damage to RTF or CSV text, so a damaged file in those formats can yield partial Markdown instead of `InvalidDocument`. An `Xlsx` hint also admits the related `.xlsm` and `.xlsb` packages, which AnyDoc reads with the same parser; they are not tested or inferred from filenames.

#### Scanned PDFs

Only a PDF's text layer is extracted. When AnyDoc reports scanned or image-only pages, the extraction fails with `PaperMuxError::NeedsOcr { pages, page_count }` instead of returning Markdown that silently leaves them out. AnyDoc can report other pages without text, such as blank pages, the same way. PaperMux does not retry, switch drivers, run OCR or contact an external service in response to any failure.

```rust
match papermux.file("storage/app/permit.pdf").markdown().await {
    Ok(markdown) => { /* ... */ }
    Err(PaperMuxError::NeedsOcr { pages, page_count }) => { /* ask for a text PDF */ }
    Err(error) => return Err(error.into()),
}
```

### Sources and format hints

Nothing is read until an output such as `markdown()` is awaited.

A local file's format is inferred from its extension. Name it explicitly for files stored under opaque keys or misleading names:

```rust
use papermux_laravel::InputFormat;

papermux.file("storage/app/objects/8f2c41").format(InputFormat::Docx).markdown().await?;
```

In-memory bytes carry no filename, so the format is required, and no temporary file is written:

```rust
papermux.bytes(document, InputFormat::Docx).markdown().await?;
```

The format is a hint, not proof. Content that detectably contradicts it, such as a PDF named `report.docx`, is rejected before parsing with `PaperMuxError::InvalidInput`. PaperMux checks the container signature (ZIP, OLE compound file, PDF or RTF header), and CSV is rejected if it opens with any of them. Several formats share a ZIP or OLE container, so a signature alone proves nothing: the AnyDoc driver also checks the identity the container declares, so a workbook named `.docx` or a presentation named `.xls` is caught too. A bare ZIP archive declares no document identity and is rejected by the parser as `InvalidDocument`. PaperMux does not try to identify arbitrary content. An explicit hint takes precedence over the filename.

### Input size limit

Every extraction accepts at most 25 MiB of source bytes (`PaperMux::DEFAULT_INPUT_SIZE_LIMIT`). An input exactly at the limit is accepted; one byte more fails with `PaperMuxError::InputTooLarge`. A request can lower the limit for itself, but never raise it:

```rust
papermux.file(path).max_input_bytes(2 * 1024 * 1024).markdown().await?;
```

The limit is enforced against the bytes actually read, not only file metadata, so a source that understates or omits its size is still cut off as soon as it passes the limit. Oversized and partial input never reaches the engine.

The limit counts source bytes only. It does not bound decompression or parser memory: a small compressed document can expand well beyond it.

### Errors

`PaperMuxError` integrates with Laravel's error handling:

| Error | Status | Meaning |
|---|---|---|
| `InputTooLarge` | 413 | The source exceeds the input size limit |
| `UnsupportedFormat` | 415 | The file's extension names no supported format |
| `InvalidInput` | 422 | No format hint, or content that contradicts it, rejected before parsing |
| `InvalidDocument` | 422 | A damaged, incomplete or encrypted document in a supported format |
| `NeedsOcr` | 422 | PDF pages are scanned or image-only |
| `ExtractionFailed` | 422 | Any other engine failure, such as a safety limit |
| `DriverUnavailable` | 503 | No driver is compiled in |
| `SourceMissing`, `SourceUnreadable` | 500 | The source does not exist or cannot be read |

Engine failures are classified by AnyDoc's typed error, never by its message. Messages never include paths, engine output or document contents.
