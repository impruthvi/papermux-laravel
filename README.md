<img src="assets/icon.svg" width="64" height="64" alt="">

# PaperMux for Laravel Rust

One API for extracting Markdown from documents in [Laravel Rust](https://laravel.com/rust) applications. The default `anydoc` feature calls the [AnyDoc](https://github.com/firecrawl/anydoc) library in process, so no command-line tools, native libraries or remote services are needed.

> Early development. Requires Rust 1.99 and Laravel Rust 0.4.

## Compatibility

These are supported targets. Check the [CI runs](https://github.com/impruthvi/papermux-laravel/actions/workflows/ci.yml) for passing jobs on a specific revision. Each job summary records the actual compiler and framework versions.

| Operating system | Rust | Laravel Rust | Cargo features |
| --- | --- | --- | --- |
| Linux and macOS | 1.99.0 (minimum) and current stable | 0.4.0 from the committed lockfile | Default and no defaults |
| Linux | Current stable | Latest resolvable 0.4.x | Default and no defaults |
| Linux | Current stable | 0.4.0 | Explicit `anydoc` alone and all features |

The only shipped feature, `anydoc`, enables the optional AnyDoc Rust dependency by default. With `default-features = false`, custom drivers and fakes work without AnyDoc. Neither mode requires a separately installed parser, PDFium or OCR software.

During beta, PaperMux supports one Laravel Rust minor at a time, currently 0.4 with framework defaults disabled. CI updates only Laravel Rust and any required dependencies in a disposable checkout. The latest compatible patch can be the baseline itself. Adopting an incompatible framework minor that requires integration changes means a new PaperMux minor release. We do not maintain parallel framework compatibility branches.

<details>
<summary>Reproduce CI locally</summary>

Use Bash and jq with Rust 1.99.0 or stable. Run the following from the repository root with each toolchain selected (for example, `export RUSTUP_TOOLCHAIN=1.99.0`). Use a fresh shell per run.

```bash
cargo fetch --locked
export CARGO_NET_OFFLINE=true CARGO_PROFILE_DEV_DEBUG=0
bash .github/check-compatibility.sh baseline
cargo build --locked
cargo test --locked
cargo check --no-default-features --locked
cargo build --no-default-features --locked
cargo test --no-default-features --locked
cargo run --no-default-features --example custom_driver --locked
```

Cargo offline mode prevents dependency downloads. Tests use local fixtures, controlled sources and Laravel test applications. Cargo does not block network access by test code.

On Linux stable, also run these checks in the same shell with rustfmt and Clippy installed.

```bash
cargo build --no-default-features --features anydoc --locked
cargo test --no-default-features --features anydoc --locked
cargo build --all-features --locked
cargo test --all-features --locked
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo clippy --all-targets --no-default-features --locked -- -D warnings
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo doc --no-deps --all-features --locked
```

For the patch job, use a fresh shell on stable and a temporary copy of the committed revision. Repeat the first block there with `latest-0.4` in place of `baseline`.

```bash
copy=$(mktemp -d)
git archive HEAD | tar -x -C "$copy"
cd "$copy"
cargo update -p laravel-rust
```

</details>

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

Jobs and console commands take the same `Inject<PaperMux>` parameter and get the same service:

```rust
#[job]
impl ImportReport {
    async fn handle(self, papermux: Inject<PaperMux>) -> laravel::Result<()> {
        let markdown = papermux.file(&self.path).markdown().await?;
        // ...
        Ok(())
    }
}

/// Print a document as Markdown.
#[command("report:markdown")]
pub async fn print_report(path: String, console: &mut Console, papermux: Inject<PaperMux>) -> laravel::Result<()> {
    console.line(papermux.file(&path).markdown().await?);
    Ok(())
}
```

### Configuration

The provider discovers the `PaperMuxConfig` section from the environment:

| Variable | Default | Meaning |
|---|---|---|
| `PAPERMUX_DRIVER` | `anydoc` | The default driver, used by every extraction that names none |
| `PAPERMUX_MAX_INPUT_BYTES` | `26214400` (25 MiB) | The application's [input size limit](#input-size-limit) |
| `PAPERMUX_TIMEOUT_SECONDS` | `60` | Total seconds per [extraction](#extraction-deadlines) |
| `PAPERMUX_ANYDOC_SLOTS` | `2` | Concurrent AnyDoc extractions per process |
| `PAPERMUX_MAX_WAITING` | `16` | Waiting places per driver. Set to zero to reject requests when all slots are busy. |

Or set them in Rust, which overrides the environment:

```rust
use laravel::Application;
use papermux_laravel::{PaperMuxConfig, PaperMuxServiceProvider};

let app = Application::configure()
    .with_providers(|providers| {
        providers.add(PaperMuxServiceProvider);
    })
    .with_config(|config, _| {
        config.section_mut::<PaperMuxConfig>().timeout_seconds = 30;
    })
    .create();
```

**Checked at boot.** The completed configuration is validated when the application boots, after every service provider and `with_services` callback has registered its drivers. The application does not start if a driver name is invalid, duplicated or reserved, the limit is zero, or the default driver is not registered (`UnknownDefaultDriver`) or not compiled in (`UnavailableDefaultDriver`). The boot error is a `PaperMuxError::InvalidConfiguration { problem }` that says what to change, for example:

```text
booting `papermux_laravel::provider::PaperMuxServiceProvider` failed: … PaperMux is misconfigured:
the default driver `csv-tables` (PAPERMUX_DRIVER) is not registered; register it with
`papermux_drivers().add(..)` or configure a registered driver.
```

A value that does not parse, such as `PAPERMUX_MAX_INPUT_BYTES=25MB`, is rejected by Laravel when the application starts. PaperMux never substitutes another driver or limit for a configured one.

### Custom drivers

A driver adapts an engine to PaperMux. Implement `Driver`, whose one required operation is Markdown. It declares which formats it extracts, and the typed options it takes (`()` for none):

```rust
use papermux_laravel::{Driver, Input, InputFormat, PaperMuxError};

pub struct CsvLines;

impl Driver for CsvLines {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        let text = std::str::from_utf8(input.bytes()).map_err(|_| PaperMuxError::InvalidDocument)?;
        Ok(text.lines().map(|line| format!("- {line}\n")).collect())
    }
}
```

PaperMux asks `supports` before reading the source, so a driver only ever receives formats it declared; answer quickly, consistently and without I/O. A driver receives an `Input`: the document's bytes, already read within the input size limit, and its resolved `InputFormat`, already checked against the content's container signature. It never handles paths, uploads, storage disks or limits, so the same driver works for every source. One driver instance serves every extraction, concurrently, so it must be `Send + Sync`.

For expensive parsing, move the entire `Input` into `laravel::task::spawn_blocking`. Call `input.check_deadline()?` **inside the closure** immediately before parsing, since the closure may have waited for a thread. Await the blocking task so the extraction slot stays occupied until the parser finishes. See the [custom driver example](examples/custom_driver.rs).

Return PaperMux's typed errors (`InvalidDocument`, `ExtractionFailed` and so on) and keep engine messages, which can quote the document, out of them. An unwinding panic while the driver extracts fails the extraction with `ParserPanicked` (see [Panics](#panics)); resume a blocking thread's panic with `std::panic::resume_unwind(error.into_panic())` when `try_into_panic` succeeds, so it reaches the same boundary. To unit-test a driver without an application, build its input with `Input::new(bytes, format)`.

Register drivers by name in the application's `with_services` callback, or from a package's service provider `register` method, with the `RegistersDrivers` extension:

```rust
use papermux_laravel::RegistersDrivers;

Application::configure()
    .with_providers(|providers| {
        providers.add(papermux_laravel::PaperMuxServiceProvider);
    })
    .with_services(|app| {
        app.papermux_drivers()
            .add("csv-lines", CsvLines)
            .add("scanner", Scanner::new());
    })
```

Names are 1 to 64 lowercase ASCII letters, digits, `-` and `_`, starting with a letter or digit. Built-in names such as `anydoc` are reserved even when their feature is off. Registering an invalid, duplicate or reserved name never replaces a driver: it is reported at boot. Each application has its own registry, so separately created applications, such as parallel tests, never share drivers or configuration.

Set `PAPERMUX_DRIVER=csv-lines` to make a driver the default. Supported extraction calls do not change, though formatting and fidelity follow the engine.

### Choosing a driver for one extraction

```rust
let markdown = papermux
    .file("storage/app/manifest.csv")
    .driver("csv-lines")
    .max_input_bytes(1024 * 1024)
    .markdown()
    .await?;
```

The selection belongs to that request alone: the shared service and its default driver are unchanged, so overlapping and later extractions keep their own selection. `driver` chains with `format` and `max_input_bytes` in any order. An unregistered name fails with `PaperMuxError::UnknownDriver`, and a built-in driver whose feature is disabled with `DriverUnavailable`. Either is reported before the source is opened, read or parsed. PaperMux never falls back to another driver.

### Discovering capabilities

Every driver extracts Markdown, but not necessarily from every format. Ask before offering a choice to a user or accepting a document:

```rust
use papermux_laravel::{Capability, InputFormat};

// The default driver.
if papermux.supports(InputFormat::Pdf, Capability::Markdown) { /* offer PDF */ }

// A driver an extraction would select by name. An unregistered name is
// `UnknownDriver`; a compiled-out built-in driver is `DriverUnavailable`.
let csv = papermux.driver_supports("csv-lines", InputFormat::Csv, Capability::Markdown)?;

// Every format the default driver extracts.
let formats: Vec<InputFormat> = InputFormat::ALL
    .iter()
    .copied()
    .filter(|&format| papermux.supports(format, Capability::Markdown))
    .collect();
```

Discovery reads no document and runs no parser. It asks the driver's own `supports` declaration, the same one every extraction is checked against, so the answer always matches what extraction does: an unsupported request fails with `UnsupportedFormat` before its source is read, and a supported one reaches the selected driver. Support is about the format, not a particular document, which can still be damaged. Markdown is the only `Capability` in this release.

### Driver options

Settings every extraction has (`format`, `max_input_bytes`, `driver`) are methods on the request. Settings only one engine understands are the driver's own typed `Options`, a plain Rust struct:

```rust
use papermux_laravel::{Driver, Input, InputFormat, OptionsProblem, PaperMuxError};

#[derive(Default)]
pub struct RowOptions {
    /// The field separator; a comma unless set.
    pub delimiter: Option<char>,
}

impl Driver for CsvRows {
    type Options = RowOptions;

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    /// Runs before the source is read. Name the option, never its value.
    fn validate(&self, options: &RowOptions, _: InputFormat) -> Result<(), OptionsProblem> {
        match options.delimiter {
            Some('"' | '\n' | '\r') => Err(OptionsProblem::InvalidValue { option: "delimiter" }),
            _ => Ok(()),
        }
    }

    async fn markdown(&self, input: Input, options: &RowOptions) -> Result<String, PaperMuxError> {
        let delimiter = options.delimiter.unwrap_or(',');
        // ...
    }
}
```

Pass them to one extraction:

```rust
let markdown = papermux
    .file("storage/app/manifest.csv")
    .driver("csv-rows")
    .options(RowOptions { delimiter: Some(';') })
    .markdown()
    .await?;
```

An extraction without options gives the driver `RowOptions::default()`. Options are checked against whichever driver is selected when the output is requested, before the source is read: another type, such as options meant for another driver, fails with `InvalidOptions { problem: OptionsProblem::Mismatched }`, and a value the driver rejects with `OptionsProblem::InvalidValue { option }`. Options are never ignored or handed to another driver, and they belong to their extraction alone: the service, overlapping and later extractions never see them. Common settings apply whatever the options say. The built-in `anydoc` driver takes no options, since its engine has none.

### What is checked before parsing

When an output is requested, PaperMux checks, in order, everything that can be known without the document: the selected driver exists, the format resolves from its hint or filename, the driver supports Markdown for it, and the options are the driver's and pass its validation. Only then is the source read within the input size limit and checked against the format, and only then is the selected driver called, once. A rejected request opens no file, touches no disk, reads no upload and runs no parser, and PaperMux never retries, switches drivers or returns another output:

```rust
match papermux.upload(file).driver("csv-rows").markdown().await {
    Ok(markdown) => Ok(markdown),
    Err(PaperMuxError::UnsupportedFormat) => Err(/* ask for a CSV file */),
    Err(PaperMuxError::InvalidOptions { problem }) => Err(/* report `problem` */),
    Err(error) => Err(error.into()),
}
```

### Custom-only installations

Without default features, PaperMux depends on no engine, and AnyDoc is not compiled:

```toml
[dependencies]
papermux-laravel = { version = "0.1", default-features = false }
```

The default driver setting is still `anydoc`, which such a build lacks, so register a driver and make it the default, or the application will not boot. The [`custom_driver` example](examples/custom_driver.rs) is a complete custom-only application: two CSV drivers, a configured default, a per-extraction override, capability discovery, typed options and a switched default under an unchanged call.

```shell
cargo run --example custom_driver --no-default-features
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

Every extraction accepts at most 25 MiB of source bytes (`PaperMux::DEFAULT_INPUT_SIZE_LIMIT`) unless the application configures another limit with `PAPERMUX_MAX_INPUT_BYTES`. An input exactly at the limit is accepted; one byte more fails with `PaperMuxError::InputTooLarge`. A request can lower the limit for itself, but never raise it:

```rust
papermux.file(path).max_input_bytes(2 * 1024 * 1024).markdown().await?;
```

The limit is enforced against the bytes actually read, not only file metadata, so a source that understates or omits its size is still cut off as soon as it passes the limit. Oversized and partial input never reaches the engine.

The limit counts source bytes only. It does not bound decompression or parser memory: a small compressed document can expand well beyond it.

### Extraction deadlines

The **60-second** budget starts when `markdown()` is first polled. Building a request uses none of it. Waiting for a slot, reading and validating the document, parsing and returning the result share one deadline. After 15 seconds in the queue and 10 seconds reading, 35 seconds remain.

Set `PAPERMUX_TIMEOUT_SECONDS` or `PaperMuxConfig::timeout_seconds` to a positive whole number of seconds. Zero, malformed or unrepresentable values fail at boot with `ConfigurationProblem::InvalidTimeout`.

Each custom driver has one slot by default. Set `PaperMuxConfig::driver_slots` by driver name to change it. Requests wait in arrival order. A full queue returns `Overloaded` immediately. If a waiter reaches its deadline, it leaves the queue without reading its source.

```rust
use papermux_laravel::{PaperMux, PaperMuxError};

async fn preview(papermux: &PaperMux) -> laravel::Result<String> {
    match papermux.file("storage/app/report.pdf").markdown().await {
        Ok(markdown) => Ok(markdown),
        Err(PaperMuxError::Overloaded) => Ok("Busy. Try again later.".into()),
        Err(PaperMuxError::Timeout) => Ok("Preview timed out. Processing may still be running.".into()),
        Err(error) => Err(error.into()),
    }
}
```

A timeout ends the caller's wait. An active read or parser may keep its slot until it finishes or unwinds. PaperMux discards late results and never retries automatically because a retry could overlap the original work. Guaranteed termination would require process isolation.

### Errors

`PaperMuxError` integrates with Laravel's error handling:

| Error | Status | Meaning |
|---|---|---|
| `InputTooLarge` | 413 | The source exceeds the input size limit |
| `UnsupportedFormat` | 415 | The file's extension names no supported format, or the selected driver does not extract the format |
| `InvalidOptions` | 422 | The options are not the selected driver's, or it rejected a value; names the option, never its value |
| `InvalidInput` | 422 | No format hint, or content that contradicts it, rejected before parsing |
| `InvalidDocument` | 422 | A damaged, incomplete or encrypted document in a supported format |
| `NeedsOcr` | 422 | PDF pages are scanned or image-only |
| `ExtractionFailed` | 422 | Any other engine failure, such as a safety limit |
| `Timeout` | 504 | The [extraction deadline](#extraction-deadlines) expired |
| `Overloaded` | 503 | The driver's slots and waiting places were full |
| `DriverUnavailable` | 503 | The selected built-in driver is not compiled in |
| `UnknownDriver` | 500 | The extraction named a driver that is not registered |
| `InvalidConfiguration` | 500 | Raised at boot, not by an extraction: a `ConfigurationProblem` such as an unknown default driver |
| `DiskUnavailable` | 500 | The named storage disk is not configured, or its configuration is invalid |
| `SourceMissing`, `SourceUnreadable` | 500 | The source does not exist or cannot be read, such as an upload whose temporary file was removed or a storage stream that failed partway (`SourceUnreadable`) |
| `ParserPanicked` | 500 | The driver panicked while extracting; the panic's payload is discarded unread |

AnyDoc's failures are classified by its typed error, never by its message. Messages never include paths, engine output or document contents.

### Panics

An unwinding panic while a driver extracts, built-in or registered, fails that extraction with `PaperMuxError::ParserPanicked` instead of unwinding into the handler, job or command. Later extractions, with the same driver too, run as usual. Match it like any other failure:

```rust
match papermux.file("storage/app/import.docx").markdown().await {
    Ok(markdown) => Ok(markdown),
    Err(PaperMuxError::ParserPanicked) => Ok("This document could not be processed.".to_owned()),
    Err(error) => Err(error.into()),
}
```

The payload, which can quote credentials or document contents, never appears in the error, its `Debug` output, Laravel's response or report. PaperMux never touches the application's panic hook, which runs before PaperMux recovers: the default hook prints the payload to standard error. Engine logging is likewise outside PaperMux's control. Catching a panic is not a sandbox: aborts, stack overflows, native crashes and memory exhaustion end the process. Extraction runs in process for trusted or controlled documents; containing those needs a separate process, which PaperMux does not provide.
