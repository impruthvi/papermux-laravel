<img src="assets/icon.svg" width="56" height="56" alt="">

# PaperMux for Laravel Rust

[![CI](https://github.com/impruthvi/papermux-laravel/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/impruthvi/papermux-laravel/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/papermux-laravel)](https://crates.io/crates/papermux-laravel)
[![docs.rs](https://img.shields.io/docsrs/papermux-laravel)](https://docs.rs/papermux-laravel)
[![MSRV](https://img.shields.io/crates/msrv/papermux-laravel)](#compatibility)
[![License: MIT](https://img.shields.io/crates/l/papermux-laravel)](LICENSE)

Extract Markdown or structured documents from a file, bytes, an upload or a Laravel storage disk. Inject **one service** into HTTP handlers, queue jobs and console commands. Change the driver without rewriting the extraction call, and test the same code without reading a document.

PaperMux runs [AnyDoc](https://github.com/firecrawl/anydoc) locally by default, without native libraries. [LiteParse](https://github.com/run-llama/liteparse) is an optional second engine for PDFs that need pages and positions. PaperMux adds consistent input limits, bounded concurrency, deadlines and typed errors. It does **not** send documents to a hosted extraction service or perform OCR. Use it for [trusted or controlled workloads](#security-and-operational-limits).

> **Unreleased:** this page describes v0.2, which is not on crates.io yet. It needs **Laravel Rust 0.7**. The released [0.1.0](https://crates.io/crates/papermux-laravel/0.1.0) needs Laravel Rust 0.4 and extracts Markdown only, with AnyDoc or your own drivers. If your application is on 0.4, stay on 0.1.0 and follow [its own README](https://github.com/impruthvi/papermux-laravel/blob/v0.1.0/README.md) until you upgrade the framework. Then read the [upgrade guide](UPGRADE.md).

## Why not call a parser crate directly?

You can. In Rust, a parser such as AnyDoc is an ordinary dependency, with no external binary or service. PaperMux is the application layer around it, which you would otherwise build yourself:

- **One injected service** for handlers, jobs and commands, with the same call for files, bytes, uploads and storage disks.
- **Swappable drivers.** Change or add an engine through configuration without rewriting extraction calls.
- **Resource control.** Input-size limits, per-driver concurrency slots with a fair waiting line, immediate overload rejection and one deadline per extraction.
- **Predictable failures.** Typed errors with HTTP statuses, and parser panics contained without leaking document contents.
- **Testing.** `PaperMux::fake()` replaces extraction in application tests without real documents or engines.

If one parser in one place is all you need, depending on it directly is simpler.

## Quick start

### Requirements and installation

Use Rust 1.99 or newer and Laravel Rust 0.7. Create an application:

```sh
cargo new --bin --vcs none paper-demo
cd paper-demo
```

Add these entries under the existing `[dependencies]` in the application's `Cargo.toml`. Until v0.2 is released, PaperMux needs a Git dependency; version `0.1` does not work with Laravel Rust 0.7.

```toml
laravel-rust = { version = "0.7.0", default-features = false }
papermux-laravel = { git = "https://github.com/impruthvi/papermux-laravel" }
```

### Register the provider and inject the service

Replace `src/main.rs` with this Laravel console application. In an existing application, add `PaperMuxServiceProvider` to your providers once. Laravel discovers the configuration and validates the service at boot.

```rust
use std::process::ExitCode;
use laravel::Application;
use laravel::console::{Console, clap};
use laravel::container::Inject;
use papermux_laravel::{PaperMux, PaperMuxServiceProvider};

#[derive(clap::Parser)]
#[command(name = "document:markdown")]
struct Preview {
    path: String,
}

#[laravel::console::command]
impl Preview {
    async fn handle(self, console: &mut Console, mux: Inject<PaperMux>) -> laravel::Result<()> {
        console.line(mux.file(self.path).markdown().await?);
        Ok(())
    }
}

fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| { providers.add(PaperMuxServiceProvider); })
        .with_commands(|commands, _| { commands.add::<Preview>(); })
        .run()
}
```

Run the command on the synthetic sample DOCX from the repository. Look for `# Harbor Lantern Field Notes` and `**quartzite tide marker**` in the output.

```sh
curl -fsSL -o report.docx https://raw.githubusercontent.com/impruthvi/papermux-laravel/main/tests/fixtures/field-notes.docx
cargo generate-lockfile
cargo run --locked -- document:markdown report.docx
```

## Choose your drivers

| Installation | PaperMux dependency | `PAPERMUX_DRIVER` | PDFium |
| --- | --- | --- | --- |
| Default: AnyDoc | No extra settings | `anydoc`, already the default | Not needed |
| AnyDoc and LiteParse | `features = ["liteparse"]` | `anydoc` unless you change it | Needed to use LiteParse |
| LiteParse only | `default-features = false, features = ["liteparse"]` | Must be `liteparse` | Needed to boot |
| Your own drivers only | `default-features = false` | Must be your driver's name | Not needed |

Stay with the default unless you need one of these:

- **PDFs as structured documents, or positions on the page.** Only LiteParse has them.
- **PDFs with some empty pages.** AnyDoc rejects a PDF when it finds pages that need OCR. LiteParse returns the text that is there.
- **A PDF whose lists or tables AnyDoc reads badly.** Compare both on your own documents.

For example, to add LiteParse to the quick start's dependency:

```toml
papermux-laravel = { git = "https://github.com/impruthvi/papermux-laravel", features = ["liteparse"] }
```

Before you deploy it, read [LiteParse and PDFium](LITEPARSE.md): offline builds, where the library goes, what is checked at boot, tested platforms and the licences to ship.

With both installed, choose LiteParse for one extraction. The next one uses the default again:

```rust
let permit = mux.file("permit.pdf").driver("liteparse").markdown().await?;
```

PaperMux never switches drivers by itself, whatever fails. In a build without AnyDoc the default driver is still `anydoc`, so the application does not boot until you set another. Cargo combines the features that all your dependencies ask for; run `cargo tree -e features -i papermux-laravel` if a driver is unexpectedly present.

## Extract Markdown

The same `Inject<PaperMux>` works in a handler or a job's `handle` method. These calls show the four sources, given a local file, a `Vec<u8>`, a Laravel `UploadedFile` and a configured `documents` disk:

```rust
use papermux_laravel::InputFormat;

let local = mux.file("report.docx").markdown().await?;
let memory = mux.bytes(bytes, InputFormat::Docx).markdown().await?;
let uploaded = mux.upload(file).markdown().await?;
let stored = mux.disk("documents", "reports/17").format(InputFormat::Docx).markdown().await?;
```

Reads start when you await `markdown()` or [`document()`](#extract-structured-documents). Bytes require a format. Otherwise, PaperMux uses the case-insensitive filename extension unless you set `.format(...)`. The hint is not proof: PaperMux checks signatures and AnyDoc can distinguish some formats inside the same container. Neither upload MIME types nor storage content types decide which parser runs.

Laravel manages the upload's temporary file. Pass `file.clone()` if you still need the handle. Set Laravel's multipart limit separately: it applies to the whole form before your handler runs. For disks, Laravel resolves the name and opens the object stream. Only local disks have been tested.

Extract inside the application context: handlers, jobs and commands have it, and `laravel::task::spawn` carries it into a task. On a plain `tokio::spawn` task, files, uploads and bytes still extract with AnyDoc, but disks fail with `DiskUnavailable`, and custom drivers that call Laravel helpers such as `laravel::task::spawn_blocking` fail with `ParserPanicked`.

See the [multipart handler](tests/upload_extraction.rs), [disk configuration](tests/disk_extraction.rs) and [job and command tests](tests/laravel_integration.rs).

### Supported formats

AnyDoc was tested with [synthetic fixtures](tests/fixtures/README.md) for these `InputFormat` variants:

| Documents | Formats |
| --- | --- |
| Word processing | `Docx`, `Doc`, `Odt`, `Rtf` |
| Spreadsheets and tables | `Xlsx`, `Xls`, `Ods`, `Csv` |
| Presentations | `Pptx`, `Ppt`, `Odp` |
| Books and text PDFs | `Epub`, `Pdf` |

LiteParse reads `Pdf` only. With either driver, only a PDF's text layer is extracted. CSV and RTF parsing can return partial results for damaged input. Formatting and fidelity depend on the driver and document.

## Extract structured documents

`document()` returns typed headings, paragraphs, lists and tables instead of Markdown:

```rust
use papermux_laravel::Content;

let document = mux.file("report.docx").document().await?;
match &document.content {
    Content::Continuous(blocks) => println!("{} blocks", blocks.len()),
    Content::Paginated(pages) => println!("{} pages", pages.len()),
}
```

AnyDoc returns continuous content without pages or positions, for every format except PDF. LiteParse returns PDFs as numbered pages, with positions where they are reliable. A `Document` serializes to JSON with `serde`, but its shape is not a storage format.

Calling both `markdown()` and `document()` parses the document twice. Text is plain, and some structure is inferred or lost. The [crate documentation](src/lib.rs) covers this under *Structured documents*: pages, positions, tables, known losses and the JSON shape. Until v0.2 is on docs.rs, read it with `cargo doc -p papermux-laravel --no-deps --open`.

## Configuration

The provider discovers `PaperMuxConfig`. No PaperMux environment settings are required for the default installation. LiteParse has no settings of its own; PDFium is found through [`PDFIUM_LIB_PATH`](LITEPARSE.md#deploy-pdfium).

| Environment variable | Default | Purpose |
| --- | ---: | --- |
| `PAPERMUX_DRIVER` | `anydoc` | Registered default driver |
| `PAPERMUX_MAX_INPUT_BYTES` | `26214400` | Maximum source size (25 MiB) |
| `PAPERMUX_ANYDOC_SLOTS` | `2` | Active AnyDoc extractions |
| `PAPERMUX_MAX_WAITING` | `16` | Waiting places per driver; zero disables waiting |
| `PAPERMUX_TIMEOUT_SECONDS` | `60` | Total budget in whole seconds |

Override fields with `config.section_mut::<PaperMuxConfig>()` in `with_config`. Set custom slot counts in `driver_slots` by registered name. The names `anydoc` and `liteparse` are reserved. Invalid registrations, unknown or unavailable defaults, zero slots, zero input limits, invalid timeouts and a LiteParse default without PDFium prevent startup.

## Custom drivers and typed options

Implement `Driver` to receive bounded bytes and the resolved format, not paths or storage credentials. This small example turns each physical CSV line into a list item. For CSV with quoted fields and multi-line records, use the [complete example](examples/custom_driver.rs).

```rust
use papermux_laravel::{Driver, Input, InputFormat, PaperMuxError};

struct Lines;

#[derive(Default)]
struct LineOptions { numbered: bool }

impl Driver for Lines {
    type Options = LineOptions;

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    async fn markdown(&self, input: Input, options: &LineOptions) -> Result<String, PaperMuxError> {
        let text = std::str::from_utf8(input.bytes()).map_err(|_| PaperMuxError::InvalidDocument)?;
        let prefix = if options.numbered { "1." } else { "-" };
        Ok(text.lines().map(|line| format!("{prefix} {line}\n")).collect())
    }
}
```

Import `papermux_laravel::RegistersDrivers` and add this callback to the application builder before `.run()`:

```rust
.with_services(|app| { app.papermux_drivers().add("lines", Lines); })
```

In an async function returning `Result`, discover support without opening a document:

```rust
use papermux_laravel::Capability;

let default_supports_csv = mux.supports(InputFormat::Csv, Capability::Markdown);
let lines_supports_csv = mux.driver_supports("lines", InputFormat::Csv, Capability::Markdown)?;
let list = mux.bytes(b"Port,Count\nBay,3\n".to_vec(), InputFormat::Csv)
    .driver("lines")
    .options(LineOptions { numbered: true })
    .markdown().await?;
```

Omitted options use the driver's `Default`. AnyDoc takes `()`. Incompatible types or values rejected by `Driver::validate` return `InvalidOptions` before reading. Unknown drivers, unsupported formats and unsupported operations also fail before reading.

A driver registered with `add` offers Markdown only. Implement `DocumentDriver` and register with `add_document_driver` to offer structured documents too.

Move expensive parsing to `laravel::task::spawn_blocking`, check `input.check_deadline()?` inside the closure just before parsing and await the task. Do not detach work from the driver. See the complete example for validation and blocking-thread panic propagation.

**Custom only:** replace the PaperMux dependency with the following and set `PAPERMUX_DRIVER=lines` after registering `Lines`.

```toml
papermux-laravel = { git = "https://github.com/impruthvi/papermux-laravel", default-features = false }
```

## Testing with `PaperMux::fake()`

In a Laravel application test, swap the service before resolving it. The fake records requests without opening sources or running an engine.

```rust
use papermux_laravel::ExpectedExtraction;

let fake = app.swap(PaperMux::fake());
fake.returns(ExpectedExtraction::file("missing.docx"), "# Report");
let mux = app.resolve::<PaperMux>().await;
assert_eq!(mux.file("missing.docx").markdown().await.unwrap(), "# Report");
fake.assert_extracted(ExpectedExtraction::file("missing.docx"))
    .assert_extracted_count(1)
    .assert_all_extracted();
```

Use `returns_document(expected, document)` and `expected.document()` for structured documents. Each programmed result answers one matching request. Unexpected extractions fail the test. Use `fails` for typed errors, `supporting` and `supporting_documents` to restrict the default, and `with_driver` or `with_document_driver` to declare named support. With no usable engine, call `app.swap(PaperMux::fake())` in the test factory **before boot**, then resolve it in the test. See [fake examples](tests/fake.rs).

## Errors and resource limits

Match the non-exhaustive `PaperMuxError`, or propagate it with `?` for Laravel's status handling. For example, in a handler returning `laravel::Result<String>`:

```rust
use papermux_laravel::PaperMuxError;

match mux.file("report.pdf").max_input_bytes(5 * 1024 * 1024).markdown().await {
    Ok(markdown) => Ok(markdown),
    Err(PaperMuxError::NeedsOcr { .. }) => Ok("Please provide a PDF with text.".into()),
    Err(error) => Err(error.into()),
}
```

`SourceMissing` indicates a missing file or disk object. `SourceUnreadable` covers failed reads, including an upload whose temporary file has disappeared. `InvalidInput` covers missing hints and detectable contradictions, `UnsupportedFormat` an unsupported extension or driver format, `UnsupportedCapability` a format the driver reads but not as a structured document, and `InvalidDocument` a parser-reported invalid document. See [all error variants and statuses](src/error.rs).

A PDF without text is reported by what the engine knows:

- `NeedsOcr` (AnyDoc) lists the pages it flags as needing OCR, even if other pages have text. It can include blank pages.
- `NoExtractableText` (LiteParse) means that the whole PDF was read and has no text. It can be blank or scanned.
- `ExtractionFailed` (LiteParse) covers a page that cannot be processed and PDFs over 1,000 pages. You never get the pages that did work.

Nothing is retried with another driver or with OCR.

Three limits apply to every extraction:

- **Size (413):** a request can lower the application ceiling, never raise it. A reported size above the limit can trigger `InputTooLarge` before reading, even if overstated. In-memory bytes over the limit fail before taking a slot or a place in the queue. During reads, exactly the limit is allowed; overflow fails even with missing or understated metadata.
- **Overload (503):** each driver has a pool shared by the application, not by the whole deployment. Custom drivers start with one slot each. LiteParse has one fixed slot for the whole process, even if it runs [several applications](https://docs.rs/papermux-laravel/latest/papermux_laravel/#capacity). Waiting is FIFO; a full queue returns `Overloaded` immediately. Cancelled or expired waiters leave the queue. PaperMux reserves a slot before reading, but bytes supplied by callers and Laravel's upload handling already cost resources.
- **Deadline (504):** one clock starts on first poll, covering queuing, reading and parsing. `Timeout` stops the caller's wait, not the parser, which cannot be stopped inside the process. Active work may continue and keeps its slot until completion or unwind. Late results are discarded.

## Security and operational limits

Extraction runs **in process**, without a sandbox, hard cancellation or crash isolation. Limits apply **before decompression**. Neither the input ceiling nor slot counts bound decompressed memory or total parser memory. Do not rely on them to safely process arbitrary hostile documents. Authorize access to paths and disk keys, and treat extracted text as untrusted when rendering it.

An unwinding panic during driver extraction can become `ParserPanicked` (500). The host panic hook runs first and may print payloads. PaperMux discards upstream messages and panic payloads from its extraction errors; it cannot control third-party logs, hooks or custom drivers. Use non-sensitive driver and option names in diagnostics. Process aborts, memory exhaustion and native crashes are not contained.

## Deployment

Build your application with its own lockfile. Deploy the release executable, normal Laravel configuration and access to the intended sources. The default driver needs no PDFium, LibreOffice, OCR software, extraction credentials or outbound extraction service. Storage and other application services can have their own requirements. LiteParse needs [PDFium beside the executable or in `PDFIUM_LIB_PATH`](LITEPARSE.md#deploy-pdfium), and [licence files](LITEPARSE.md#licences-to-ship) if you distribute the result.

<details>
<summary>Reproduce the quick start in Docker</summary>

Use a clean build context containing only the quick start's `paper-demo/` with `Cargo.toml`, `Cargo.lock`, `src/main.rs` and `report.docx`. Save this as `Dockerfile` beside that directory. Do not include secrets, local build outputs or other application files.

```dockerfile
FROM rust:1.100-slim-bookworm AS build
WORKDIR /build
COPY paper-demo/ paper-demo/
WORKDIR /build/paper-demo
RUN rustc -Vv && cargo fetch --locked
RUN cargo build --release --locked --offline

FROM debian:bookworm-slim
WORKDIR /app
COPY --from=build /build/paper-demo/target/release/paper-demo ./
COPY paper-demo/report.docx ./
ENTRYPOINT ["./paper-demo", "document:markdown", "report.docx"]
```

```sh
docker build --no-cache -t paper-demo:smoke .
docker run --rm --network none paper-demo:smoke
```

Check for the same heading and bold text as the quick start. This tests Laravel boot and command execution, not a long-running web or queue deployment. The image includes a sample document for verification only.

</details>

## Compatibility

PaperMux supports one Laravel Rust minor at a time during beta, with framework defaults disabled:

| PaperMux | Laravel Rust | Rust |
| --- | --- | --- |
| 0.2 (unreleased) | 0.7 | 1.99 or newer |
| 0.1.0 | 0.4 | 1.99 or newer |

Cargo treats each 0.x minor of the framework as incompatible, so other combinations put two copies of it in your application, and it does not compile.

<!-- When hosted CI has run with Laravel Rust 0.7, replace the "Hosted CI: pending" row and the sentence about it below, and update the platform table in LITEPARSE.md. -->

| Evidence | Platform | Rust | Laravel Rust | Coverage |
| --- | --- | --- | --- | --- |
| **Hosted CI: pending** | Linux x86_64, Linux ARM64, macOS ARM64 | 1.99.0 and stable | 0.7.0 | No results yet |
| Local run, before hosted CI | macOS ARM64 | 1.99.0 and stable (1.101.0) | 0.7.0 | All four driver selections, with and without PDFium |
| [Hosted CI, `c7d44d8`](https://github.com/impruthvi/papermux-laravel/actions/runs/52273028873) | Linux x86_64, Linux ARM64, macOS ARM64 | 1.99.0 and stable (1.101.0) | 0.4.0 | All four driver selections, with and without PDFium |
| Same run | Linux x86_64 | Stable | 0.4.0 | Formatting, Clippy, rustdoc, package contents; separate compatible-patch job |
| Local Docker, v0.1.0 | Debian 12 ARM64 | 1.100.1 | 0.4.0 | Default release command, AnyDoc 0.2.5 |

Hosted results for Laravel Rust 0.7 are pending. The linked run tested an earlier revision with 0.4.0 and says nothing about 0.7. The patch job resolves the latest compatible 0.7.x; patches after 0.7.0 are unverified. Windows and Laravel Cloud are provisional: neither has been tested. Hosted results apply only to the linked revision.

## Development and testing

From the repository root, with Bash, jq, rustfmt and Clippy:

```sh
cargo fetch --locked
export CARGO_NET_OFFLINE=true CARGO_PROFILE_DEV_DEBUG=0
bash .github/check-compatibility.sh baseline
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo test --no-default-features --locked
cargo test --no-default-features --features anydoc --locked
cargo test --all-features --locked
cargo run --no-default-features --example custom_driver --locked
cargo doc --no-deps --all-features --locked
```

LiteParse has its own checks, which provision PDFium for a native Linux x86_64, Linux ARM64 or macOS ARM64 machine and also run with the library missing. Pass the Rust target and `none`, `anydoc`, `liteparse` or `both`:

```sh
bash .github/check-features.sh aarch64-apple-darwin both
```

The scripts, `.github/` and the workflow are in the [repository](https://github.com/impruthvi/papermux-laravel), not in the published crate. To change the pinned LiteParse, follow [these checks](LITEPARSE.md#upgrade-liteparse).

Repeat on Rust 1.99.0 and stable. To reproduce the patch job in a disposable checkout, run `cargo update -p laravel-rust` **before** fetching and enabling offline mode, then use `latest-0.7` instead of `baseline`. See `.github/workflows/ci.yml` in the repository for the full build and lint matrix. Offline mode prevents Cargo downloads; it is not a network sandbox.

## Credits and license

PaperMux is an independent project inspired by [Parsel PHP](https://github.com/shipfastlabs/parsel) by Shipfastlabs. It is not affiliated with or endorsed by Shipfastlabs. [AnyDoc](https://github.com/firecrawl/anydoc) provides the default extraction engine, and [LiteParse](https://github.com/run-llama/liteparse), under the Apache License 2.0, the optional one for PDFs.

Original PaperMux work is licensed under the [MIT License](LICENSE). See [fixture provenance](tests/fixtures/README.md) for test documents and embedded resources.
