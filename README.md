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

The format is a hint, not proof. Content that detectably contradicts it, such as a PDF named `report.docx`, is rejected before parsing with `PaperMuxError::InvalidInput`. PaperMux checks the container signature, and the AnyDoc driver also checks a package's declared identity, so an EPUB or spreadsheet named `.docx` is caught too. It does not try to identify arbitrary content. An explicit hint takes precedence over the filename.

### Input size limit

Every extraction accepts at most 25 MiB of source bytes (`PaperMux::DEFAULT_INPUT_SIZE_LIMIT`). An input exactly at the limit is accepted; one byte more fails with `PaperMuxError::InputTooLarge`. A request can lower the limit for itself, but never raise it:

```rust
papermux.file(path).max_input_bytes(2 * 1024 * 1024).markdown().await?;
```

The limit is enforced against the bytes actually read, not only file metadata, so a source that understates or omits its size is still cut off as soon as it passes the limit. Oversized and partial input never reaches the engine.

The limit counts source bytes only. It does not bound decompression or parser memory: a small compressed document can expand well beyond it.

### Errors

`PaperMuxError` integrates with Laravel's error handling. Rejected inputs render as `413` (`InputTooLarge`) or `422` (`InvalidInput`, `ExtractionFailed`); missing (`SourceMissing`) and unreadable (`SourceUnreadable`) sources are server errors. Messages never include paths, engine output or document contents.
