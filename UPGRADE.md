# Upgrade guide

## From 0.1.0 to 0.2

v0.2 is not on crates.io yet. This guide compares the main branch with the
`v0.1.0` tag.

Most applications need no changes. Markdown calls, sources, configuration names
and default values are the same, AnyDoc is still the default driver, and the
default installation still needs no native library.

### Check these first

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
