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
