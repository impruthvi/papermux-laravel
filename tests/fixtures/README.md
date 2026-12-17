# Test fixtures

Every fixture is original content written for PaperMux's tests. The tests read
only the committed files, so they need no native tools; the steps below are
how the files were made.

| Fixture | Source | Made with |
|---|---|---|
| `field-notes.docx` | — | Original DOCX from the first extraction slice |
| `tide-ledger.{odt,doc,rtf,pdf}` | `sources/tide-ledger.html` | LibreOffice: HTML (StarWriter) to ODT, then ODT to each format |
| `beacons.{xlsx,xls,ods}` | `sources/beacons.fods` | LibreOffice |
| `signal-drill.{pptx,ppt,odp}` | `sources/signal-drill.fodp` | LibreOffice; the PPT was repacked without its `SummaryInformation` thumbnail stream, which LibreOffice always writes and which held over 90% of the file |
| `lighthouse-almanac.epub` | `sources/lighthouse-almanac.py` | `python3 sources/lighthouse-almanac.py lighthouse-almanac.epub` |
| `berth-manifest.csv` | — | Written by hand |
| `scanned-permit.pdf` | — | ImageMagick: text rendered to an image, saved as an image-only PDF |

LibreOffice ran headless with a fresh profile and thumbnails disabled, for
example `soffice --headless --convert-to xlsx sources/beacons.fods`.
