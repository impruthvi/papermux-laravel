# Test fixtures

The sample text and data are synthetic, written for PaperMux's tests. The
tests read the committed files; the tools below are not runtime requirements.
The MIT license covers original project work, not third-party resources.

| Fixture | Source | Made with |
|---|---|---|
| `field-notes.docx` | — | Original DOCX from the first extraction slice |
| `watch-log.odt` | `sources/watch-log.py` | Python standard library; merged header, vertical span and footnote |
| `note-order.docx` | `sources/note-order.py` | Python standard library; reversed footnote definitions |
| `tide-ledger.{odt,doc,rtf}` | `sources/tide-ledger.html` | LibreOffice: HTML (StarWriter) to ODT, then ODT to DOC and RTF |
| `tide-ledger.pdf` | `sources/tide-ledger.html` | `sources/tide-ledger.py` with ReportLab, as described below |
| `beacons.{xlsx,xls,ods}` | `sources/beacons.fods` | LibreOffice |
| `signal-drill.{pptx,ppt,odp}` | `sources/signal-drill.fodp` | LibreOffice; the PPT was repacked without its `SummaryInformation` thumbnail stream, which LibreOffice always writes and which held over 90% of the file |
| `lighthouse-almanac.epub` | `sources/lighthouse-almanac.py` | `python3 sources/lighthouse-almanac.py lighthouse-almanac.epub` |
| `berth-manifest.csv` | — | Written by hand |
| `sealed-log.pdf` | `sources/sealed-log.py` | Python standard library; needs a password to open (`python3 sources/sealed-log.py sealed-log.pdf`) |
| `scanned-permit.pdf` | — | ImageMagick: text rendered to an image, saved as an image-only PDF |

LibreOffice ran headless with a fresh profile and thumbnails disabled, for
example `soffice --headless --convert-to xlsx sources/beacons.fods`.

## Reproduce the text PDF

The generator reads the same synthetic HTML body as the other Tide Ledger
fixtures. It draws the styled text, bullets and table rules directly, using
only standard PDF font names (`Times-Roman`, `Times-Bold`, `Times-Italic`).
The viewer supplies the glyphs. No font programs or copied PDF objects are
included. The generator fixes metadata, disables compression and rejects
output containing `/FontFile`, `/FontFile2` or `/FontFile3`.

From `tests/fixtures/`, with Python 3.11 and `uv` (generation only):

```sh
output=$(mktemp)
uv run --no-project --python 3.11 --with reportlab==4.4.10 python sources/tide-ledger.py "$output"
cmp "$output" tide-ledger.pdf
```

To replace the fixture, pass `tide-ledger.pdf` as the output path instead.
For an independent check, run `pdffonts tide-ledger.pdf` with Poppler.
Expect just the three Type 1 fonts above, with `emb` and `sub` both `no`.
