# LiteParse and PDFium

The optional `liteparse` driver reads PDFs by their layout. It extracts
Markdown, and structured documents with pages and positions. It reads no other
format and never converts one. Its engine needs PDFium, a native library that
you deploy with your application. The default installation needs none of this.

`liteparse` is a feature of PaperMux v0.2, which needs Laravel Rust 0.7 and is
not on crates.io yet. Until it is, depend on the repository, as the examples here
do.

## Install LiteParse

Beside AnyDoc, which stays the default driver:

```toml
[dependencies]
laravel-rust = { version = "0.7.0", default-features = false }
papermux-laravel = { git = "https://github.com/impruthvi/papermux-laravel", features = ["liteparse"] }
```

Name the driver on the extractions that should use it. Every other extraction
keeps the default:

```rust,no_run
use laravel::container::Inject;
use papermux_laravel::PaperMux;

async fn permit(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    let permit = papermux.file("storage/app/permit.pdf");
    Ok(permit.driver("liteparse").markdown().await?)
}
```

Or without AnyDoc:

```toml
[dependencies]
laravel-rust = { version = "0.7.0", default-features = false }
papermux-laravel = { git = "https://github.com/impruthvi/papermux-laravel", default-features = false, features = ["liteparse"] }
```

The default driver is still `anydoc`, which this build leaves out, so select
LiteParse or the application does not boot:

```sh
PAPERMUX_DRIVER=liteparse
```

You can set the same default with both drivers installed. Extractions that name
no driver then accept only PDFs, and other formats need `.driver("anydoc")`.

LiteParse takes no driver options and has [one fixed extraction
slot](https://docs.rs/papermux-laravel/latest/papermux_laravel/#capacity) per
process. PaperMux turns OCR off.

## Build with PDFium

Without further setup, building LiteParse downloads the PDFium release for your
target from `run-llama/pdfium-binaries` on GitHub and checks its SHA-256. The
download is kept in `$XDG_CACHE_HOME/pdfium-rs`, or `~/.cache/pdfium-rs` on
Linux and `~/Library/Caches/pdfium-rs` on macOS. This happens only while
building: a running application never downloads anything.

### Build offline

Cargo's `--offline` flag does not stop that download, because the build script
makes it. Fetch both Cargo's dependencies and PDFium while you have a network:

```sh
asset=pdfium-linux-x64
cargo fetch --locked
curl -fsSLO "https://github.com/run-llama/pdfium-binaries/releases/download/chromium%2F8193/$asset.tgz"
shasum -a 256 "$asset.tgz"
mkdir -p vendor/pdfium
tar -xzf "$asset.tgz" -C vendor/pdfium
```

Compare the hash with this table yourself. The build does not check a library
you supply.

| Rust target | Asset | SHA-256 |
| --- | --- | --- |
| `x86_64-unknown-linux-gnu` | `pdfium-linux-x64` | `710f32f225a40161fe08d0abadb900661a85a7995ce618d7e56825ec6521df75` |
| `aarch64-unknown-linux-gnu` | `pdfium-linux-arm64` | `fd2706a65384f997619e02f11c2689bc5624ca66803e019b400d540b7e7d4f75` |
| `aarch64-apple-darwin` | `pdfium-mac-arm64` | `aa30b19e440283100ca716ed3f9cd920a2069e52de0dfbcfc614ab3f21df6ff8` |

Then build without a network:

```sh
export PDFIUM_LIB_PATH="$PWD/vendor/pdfium/lib"
export PDFIUM_INCLUDE_PATH="$PWD/vendor/pdfium/include"
cargo build --release --locked --offline
```

Set both variables. With only one, the build ignores it and tries to download.
Cargo does not notice when they change, so after changing them run
`cargo clean --release -p liteparse-pdfium-sys`, or without `--release` for a
debug build.

## Deploy PDFium

Ship the library built for the target you deploy to: `lib/libpdfium.so` on
Linux, `lib/libpdfium.dylib` on macOS. Take it from the archive above, or from
`chromium_8193/<asset>/` in the download cache of a build that fetched it. Put
it in the directory that holds the executable, or in any directory named by
`PDFIUM_LIB_PATH` when the application starts:

```sh
cp vendor/pdfium/lib/libpdfium.so target/release/
```

The first of these that holds a loadable library is used:

1. The directory in `PDFIUM_LIB_PATH`, read from the running process.
2. The directory the build used. Its path is compiled into the executable.
3. The directory of the executable.
4. The system's library search path, such as `LD_LIBRARY_PATH`.

The second place means that an application works on the machine that built it
with no setup, and can then fail on the server. It also means that a wrong
`PDFIUM_LIB_PATH` goes unnoticed on the build machine. Test the deployed files
on another machine or in a container.

`PDFIUM_LIB_PATH` therefore has two jobs. While building it is used with
`PDFIUM_INCLUDE_PATH`; at run time it is used alone.

A value in the application's `.env` file never reaches Cargo, but works at run
time if `main` ends in `.run()`, as in the README's quick start. Laravel then loads
it into the process, both for a LiteParse default and for `.driver("liteparse")`:

- Laravel reads `.env` from the directory the application starts in.
- A `PDFIUM_LIB_PATH` that the process already has wins, even if it is empty.
- Only `run` does this. If you create the application inside your own async
  runtime and call `serve`, or build it in a test, set the variable in the real
  environment instead.

### When PDFium is checked

| LiteParse is | PDFium is loaded | If it cannot be loaded |
| --- | --- | --- |
| The default driver | While the application boots | The application does not start |
| Selected with `.driver("liteparse")` | In the first such extraction, after its source is read | That extraction fails; others are unaffected |
| Installed but unused, or replaced by the fake | Never | Nothing happens |

Either failure is `PaperMuxError::DriverUnavailable`. `supports` and
`driver_supports` report what a driver can do, not whether PDFium is present.
If you use LiteParse only for some extractions, extract a small PDF after each
deployment to find a missing library early.

### Troubleshoot `DriverUnavailable`

First find out which part is missing. If
`driver_supports("liteparse", InputFormat::Pdf, Capability::Markdown)` is also
`Err(DriverUnavailable)`, the `liteparse` feature is not enabled in this build.
Check `cargo tree -e features -i papermux-laravel`. If it is `Ok(true)`, PDFium
did not load:

- **It is not where the process looks.** Check the directory of the executable
  that really runs, and `PDFIUM_LIB_PATH` as that process sees it. A service
  manager or container may not pass on your shell's variables. The variable
  names a directory, not the file, and the file must keep its name.
- **It is for another platform.** Compare `file libpdfium.so` with `file` on the
  executable.
- **Its own dependencies are missing.** Run `ldd libpdfium.so` on the server.
  The Linux libraries above need glibc 2.17 or newer and `libgcc_s.so.1`. They
  do not suit Alpine's musl.
- **The process is still running from before the fix.** The result of the first
  check is kept, so restart the application.

PaperMux does not repeat the loader's message. To see which places are searched
or which library is loaded, start the application with `LD_DEBUG=libs` on Linux
or `DYLD_PRINT_LIBRARIES=1` on macOS.

## Platforms

| Platform | Status |
| --- | --- |
| macOS ARM64 | Tested locally with Laravel Rust 0.7.0, on Rust 1.99.0 and stable (1.101.0). **Hosted CI: pending** |
| Linux x86_64 and ARM64 (glibc) | **Hosted CI: pending** with Laravel Rust 0.7.0 |
| Windows, Laravel Cloud | Provisional: not tested |
| Anything else, including musl and Intel Macs | Not tested |

An earlier revision passed [hosted
CI](https://github.com/impruthvi/papermux-laravel/actions/runs/52273028873) on
all three with Laravel Rust 0.4.0. That run says nothing about 0.7.

Each CI job runs all four driver selections: neither, each alone, and both. It
extracts real PDFs with PDFium in place, and checks in separate processes
what happens without it. The upstream project also publishes PDFium for other
targets, which says nothing about whether PaperMux works there.

## Licences to ship

PaperMux itself is MIT. A binary that includes LiteParse also carries other
people's work. This section describes what the sources contain; it is not legal
advice. If you give the executable, an image or the library to anyone else,
include at least:

- **The Apache License 2.0** for `liteparse`, `liteparse-pdfium` and
  `liteparse-pdfium-sys`. The published crates declare it but do not contain its
  text, so tools that collect licence files can miss it. Take it from
  [LiteParse's repository](https://github.com/run-llama/liteparse/blob/6269ef2cd43ce25e0fa48509509febf7a85f731e/LICENSE).
  That revision has no `NOTICE` file.
- **The PDFium archive's `LICENSE` file and its whole `licenses/` directory**,
  beside the library or in your notices. `LICENSE` covers the packaging, and
  `licenses/` covers PDFium and the libraries inside it. The build does not copy
  either one for you.
- **The credits that those licences ask for in your documentation.** FreeType's
  asks you to acknowledge that you use its code. For libjpeg-turbo, include the
  sentence "This software is based in part on the work of the Independent JPEG
  Group."
- **The notices of the other Rust crates in your build.** List them from your own
  lockfile and features, for example with
  `cargo tree -e normal --prefix none -f '{p} {l}'`.

Read the files in the archive you ship. This list was checked against the three
archives above.

## Upgrade LiteParse

Applications do not choose the LiteParse version. PaperMux pins
`liteparse =2.26.0` and `liteparse-pdfium =1.19.0` exactly, so `cargo update`
does not move them. When a PaperMux release does:

- Replace the PDFium you supply for offline builds and deployments. The release
  its build script expects can change.
- Read the licences in the new archive again.
- Extract some of your own PDFs and compare. Layout, headings and tables are the
  engine's judgement and can change between versions.

Anyone changing the pins in PaperMux should also:

1. Pin the `liteparse-pdfium` version that the new `liteparse` depends on, so that
   the readiness check and the engine load the same library.
2. Read `PDFIUM_RELEASE_TAG` and the hashes in `liteparse-pdfium-sys`'s
   `build.rs`, and the search order in its `src/dynamic.rs`, and update this page.
3. Compare the defaults of `LiteParseConfig`. PaperMux relies on some, such as
   the limit of 1,000 pages, and a new setting could enable OCR, a model or a
   download.
4. Review the change in the dependency tree and its licences.
5. Run `.github/check-features.sh` with `liteparse` and `both` on every tested
   target. The script is in the
   [repository](https://github.com/impruthvi/papermux-laravel/blob/main/.github/check-features.sh),
   not in the published crate.

## OCR

There is no OCR in this version, with either driver. LiteParse has OCR
backends. PaperMux builds it without the local ones, turns OCR off for every
extraction, sets no OCR server, and has no setting to change this. Local OCR is
deferred to a later release, and only for applications that turn it on.
