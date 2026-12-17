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

### Uploaded files

Pass a Laravel `UploadedFile` straight to `upload`. There is no need to store it on a disk first:

```rust
use laravel::container::Inject;
use laravel::http::UploadedFile;
use laravel::http::middleware::LimitUploads;
use laravel::validation::Valid;
use papermux_laravel::{InputFormat, PaperMux};

#[laravel::input]
#[validate(anyone)]
pub struct ImportDocument {
    #[validate(required)]
    document: UploadedFile,
}

pub async fn import(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<ImportDocument>,
) -> laravel::Result<String> {
    Ok(papermux.upload(form.document).markdown().await?)
}

// routes: Laravel's form limit must admit the largest upload you accept.
route.post("/imports", import).middleware(LimitUploads::megabytes(26));
```

Name the format for uploads without a usable extension, and lower the input size limit for a stricter endpoint:

```rust
papermux
    .upload(form.document)
    .format(InputFormat::Docx)
    .max_input_bytes(5 * 1024 * 1024)
    .markdown()
    .await?
```

**Ownership and lifetime.** Laravel streams each upload to a temporary file and deletes it once the request and every clone of the `UploadedFile` are done with it. `upload` takes the handle by value. Cloning it is cheap and shares the file without copying it, so pass `file.clone()` if the handler still needs the upload. The extraction keeps the temporary file alive until it has been read, even if it runs on another task. Nothing is read until `markdown()` is awaited, and PaperMux writes no temporary file or storage object of its own. Once the extraction and the request are dropped, Laravel cleans up as usual.

**Client metadata is untrusted.** Only the extension of the client's filename is used, as a format hint. The name is never used as a path, and the client's content type is ignored. Content that contradicts the hint is rejected before parsing, as for every other source.

**Two separate limits.** Laravel's `LimitUploads` middleware (16 MiB by default) bounds the whole multipart form while it arrives, before your handler runs, and fails with its own `413`. PaperMux's input size limit (25 MiB by default, or lower per extraction) bounds the bytes it reads from the upload's temporary file. It is checked against those bytes, not the upload's reported size. To accept uploads near PaperMux's limit, raise `LimitUploads` on the route. Raising it does not raise PaperMux's limit.

**Security boundary.** Accepting an upload does not make it safe to extract. Engines run in process: the input size limit does not bound decompression or parser memory, and a native crash or abort in an engine takes down the process. Use upload extraction for trusted or controlled workloads, not arbitrary hostile documents.

### Storage disks

Name a disk from your `config.filesystems` and an object key. PaperMux reads the object through Laravel's storage, so there is no need to download it or write a local copy first:

```rust
let markdown = papermux
    .disk("local", "reports/annual-report.pdf")
    .markdown()
    .await?;
```

The format comes from the key's extension. Objects stored under opaque keys need an explicit hint, and an endpoint can tighten the input size limit:

```rust
papermux
    .disk("documents", "objects/8f2c41")
    .format(InputFormat::Docx)
    .max_input_bytes(5 * 1024 * 1024)
    .markdown()
    .await?
```

**Deferred and named.** Building a request stores only the disk name and key: no disk lookup, metadata request or read. When `markdown()` is awaited, PaperMux resolves the format first, so an unsupported extension never touches storage. It then resolves the disk with `laravel::storage::disk` and opens the object with `Disk::read_stream`. An undefined or misconfigured disk fails with `PaperMuxError::DiskUnavailable`. PaperMux never falls back to the default disk or another disk, and never retries.

**Streaming within the limit.** The size Laravel reports when it opens the object is checked before any content is read. The stream itself then enforces the limit: each chunk is checked before it is copied, the buffer never grows past the limit, and the read stops as soon as the object passes it. Missing or understated metadata cannot bypass the limit, and partial or oversized content never reaches the engine. The engine needs the whole document in memory, so an accepted object is held once, up to the limit.

**Untrusted metadata.** The key's extension is only a hint, and the object's stored content type is ignored. Content that contradicts the hint is rejected before parsing, as for every other source.

**Failures.** A missing object is `SourceMissing`. An object that exists but cannot be read is `SourceUnreadable`, with only the I/O error kind kept: for example `PermissionDenied`, or `InvalidInput` for a key Laravel rejects, such as one with `..`. A stream that fails partway is also `SourceUnreadable`, and nothing read before the failure is parsed. Laravel's own storage error is discarded, so disk roots, buckets, keys and signed URLs never appear in PaperMux's errors or `Debug` output.

**Security boundary.** A stored object is no safer to extract than an upload: engines run in process, and the input size limit does not bound decompression or parser memory. Extract objects from trusted or controlled sources only.

**Verified backends.** PaperMux's tests run against Laravel's local disks, offline. PaperMux contains no storage client of its own: it uses whatever `Disk` Laravel resolves and respects that disk's own path rules, such as refusing keys outside a local disk's root. Laravel Rust also offers S3, Laravel Cloud and read-through disks behind the same API (S3 needs Laravel Rust's `s3` feature, enabled by your application). PaperMux does not test them and makes no further claims about them. Note that a read-through disk with promotion enabled copies an object found on its fallback to the primary, and Laravel does that before PaperMux sees the object or its size.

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
| `DiskUnavailable` | 500 | The named storage disk is not configured, or its configuration is invalid |
| `SourceMissing`, `SourceUnreadable` | 500 | The source does not exist or cannot be read, such as an upload whose temporary file was removed or a storage stream that failed partway (`SourceUnreadable`) |

Engine failures are classified by AnyDoc's typed error, never by its message. Messages never include paths, engine output or document contents.
