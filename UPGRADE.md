# Upgrade guide

## From 0.1.0 to 0.2

v0.2 is not on crates.io yet. This guide compares the main branch with the
`v0.1.0` tag.

> **v0.2 needs Laravel Rust 0.7.** PaperMux 0.1.0 needs Laravel Rust 0.4. If your
> application is on Laravel Rust 0.4, stay on PaperMux 0.1.0 until you upgrade the
> framework.

### Upgrade Laravel Rust first

PaperMux supports one minor version of Laravel Rust at a time, and no PaperMux
version works with 0.5 or 0.6. Move both dependencies together:

1. Read [Laravel Rust's upgrade
   guide](https://github.com/laravel/rust-framework/blob/v0.7.0/docs/upgrade.md).
   From 0.4, apply its sections for v0.5.0, v0.6.0 and v0.7.0 in that order. It
   covers your own code: models, migrations, queues, authentication and more.
2. Change both entries in `Cargo.toml`. Until v0.2 is on crates.io, PaperMux is a
   Git dependency. Keep the features you already use on either entry.

   ```toml
   laravel-rust = { version = "0.7.0", default-features = false }
   papermux-laravel = { git = "https://github.com/impruthvi/papermux-laravel" }
   ```

3. Run `cargo tree -i laravel-rust`. It must find one version. If it reports that
   the specification is ambiguous, another dependency still needs an older
   framework, and types such as `PaperMuxServiceProvider` do not fit your
   application.

The minimum Rust version is still 1.99.

After that, PaperMux itself asks little of most applications. Markdown calls,
sources, configuration names and default values are the same, AnyDoc is still
the default driver, and the default installation still needs no native library.

### Then check these

**`liteparse` is now a reserved driver name.** It is reserved in every build,
with or without the `liteparse` feature. If you registered your own driver under
that name, the application no longer boots and reports
`ConfigurationProblem::ReservedDriverName`. Rename it everywhere you use it:

- the registration, `papermux_drivers().add("liteparse", ..)`
- `PAPERMUX_DRIVER` or `PaperMuxConfig::driver`
- the key in `PaperMuxConfig::driver_slots`, which now fails with
  `ConfigurationProblem::UnknownSlotsDriver` even if its driver was renamed
- `.driver("liteparse")` and `driver_supports("liteparse", ..)`
- `ExpectedExtraction::driver("liteparse")` in tests. The fake accepts any
  name, so a test can keep passing after the real application stops booting.

If you did not register it, the name is now unavailable rather than unknown:
without the feature, an extraction fails with `DriverUnavailable` (503) instead
of `UnknownDriver` (500), and a default of `liteparse` with
`UnavailableDefaultDriver` instead of `UnknownDefaultDriver`.

**`PaperMuxError` has two new variants**, `UnsupportedCapability` (415) and
`NoExtractableText` (422). The enum was already non-exhaustive, so your matches
compile, and your `_` arm receives the new errors. Neither can come from a
Markdown extraction with AnyDoc. A custom driver can return them.

**`Capability` has a new variant**, `Document`. It was non-exhaustive too.

### Changes you are unlikely to notice

- **New exported names.** `use papermux_laravel::*` now also imports `Block`,
  `BlockKind`, `BoundingBox`, `Cell`, `Content`, `Document`, `DocumentDriver`,
  `Page`, `Row` and `Table`. If another glob import has one of these names, name
  the one you mean.
- **New methods.** `Extraction::document`, `ExpectedExtraction::document`,
  `Drivers::add_document_driver`, and `returns_document`,
  `supporting_documents` and `with_document_driver` on `PaperMux`. They take
  precedence over methods with the same name from your own extension traits.
- **`DriverUnavailable` means more.** It also reports that PDFium could not be
  loaded. Its message is different in builds with the `liteparse` feature.
- **Message texts** of the strict fake have changed. Do not compare them.
- **`InputFormat` implements `serde::Serialize`**, as snake_case names such as
  `"docx"`. `serde` is now a direct dependency.

### Custom drivers

Drivers registered with `Drivers::add` compile and work as before, and offer
Markdown only. Nothing changes until you opt in to structured documents:
implement `DocumentDriver` beside `Driver` and register the driver with
`add_document_driver` instead of `add`. Implementing the trait alone changes
nothing. The [crate documentation](src/lib.rs) has an example under *Structured
documents from custom drivers*.

### Tests with the fake

`PaperMux::fake()` works as before: an expectation means Markdown unless you add
`.document()`. The default driver of a fake offers both operations for every
format, which is more than AnyDoc does. To test that your application handles a
PDF without structured extraction, limit it with `supporting_documents`. A
driver declared with `with_driver` offers Markdown only.

### New in this version

You can adopt these when you need them:

- Structured documents with `.document()`, which the default installation offers
  for every format except PDF.
- LiteParse, an optional driver for PDFs that needs PDFium. See
  [LiteParse and PDFium](LITEPARSE.md).
