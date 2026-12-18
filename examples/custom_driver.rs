//! Custom PaperMux drivers, without AnyDoc or any default Cargo feature.
//!
//! Two drivers render CSV as Markdown in different shapes: `csv-table` as a
//! table and `csv-records` as a section per record. The application
//! registers both, picks one as its default and overrides it for a single
//! extraction. It asks which formats each driver supports before
//! extracting, passes `csv-records` its typed options, and shows requests
//! rejected before any source is read or parser runs. A second application
//! switches the default, and the same extraction call follows it.
//!
//! ```shell
//! cargo run --example custom_driver --no-default-features
//! ```

use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use papermux_laravel::{
    Capability, Driver, Input, InputFormat, OptionsProblem, PaperMux, PaperMuxError,
    PaperMuxServiceProvider, RegistersDrivers,
};

/// A berth manifest with a quoted comma, an escaped quote, a line break in a
/// field and a pipe, all of which a naive split would get wrong.
const MANIFEST: &str = "\
Vessel,Berth,Cargo
Marrow Gull,4,\"Salt, cod\"
Quiet Heron,7,\"Rope \"\"Manila\"\" grade\"
Tern | II,2,\"Lamp oil
(two casks)\"
";

/// Renders CSV as a Markdown table, the first row as its header.
struct CsvTable;

impl Driver for CsvTable {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        let rows = parse(input).await?;
        let Some((header, records)) = rows.split_first() else {
            return Ok(String::new());
        };
        let line = |cells: &[String]| {
            let cells: Vec<_> = cells
                .iter()
                .map(|cell| inline(cell).replace('|', "\\|"))
                .collect();
            format!("| {} |\n", cells.join(" | "))
        };
        let mut markdown = line(header);
        markdown.push_str(&line(&vec!["---".to_owned(); header.len()]));
        for record in records {
            markdown.push_str(&line(record));
        }
        Ok(markdown)
    }
}

/// `csv-records` options: settings only this driver understands.
pub struct RecordOptions {
    /// The Markdown heading level of each record's title, 1 to 6.
    pub heading_level: u8,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self { heading_level: 2 }
    }
}

/// Renders each CSV record as a section, titled by its first field, listing
/// the remaining fields by column name.
struct CsvRecords;

impl Driver for CsvRecords {
    type Options = RecordOptions;

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    /// Runs before the source is read, so a bad level costs no I/O.
    fn validate(&self, options: &RecordOptions, _: InputFormat) -> Result<(), OptionsProblem> {
        if !(1..=6).contains(&options.heading_level) {
            return Err(OptionsProblem::InvalidValue {
                option: "heading_level",
            });
        }
        Ok(())
    }

    async fn markdown(
        &self,
        input: Input,
        options: &RecordOptions,
    ) -> Result<String, PaperMuxError> {
        let heading = "#".repeat(usize::from(options.heading_level));
        let rows = parse(input).await?;
        let Some((header, records)) = rows.split_first() else {
            return Ok(String::new());
        };
        let mut sections = Vec::with_capacity(records.len());
        for record in records {
            let mut section = format!("{heading} {}\n\n", inline(&record[0]));
            for (column, value) in header.iter().zip(record).skip(1) {
                let (column, value) = (inline(column), inline(value));
                section.push_str(&format!("- **{column}:** {value}\n"));
            }
            sections.push(section);
        }
        Ok(sections.join("\n"))
    }
}

/// Folds a field's line breaks, which quoted CSV fields may hold, so the
/// field stays within its table cell, heading or list item.
fn inline(field: &str) -> String {
    field.lines().map(str::trim).collect::<Vec<_>>().join(" ")
}

/// Parses the input as CSV on a blocking thread, taking the bytes without
/// copying them. Both drivers declare only CSV, so PaperMux never hands
/// them anything else.
async fn parse(input: Input) -> Result<Vec<Vec<String>>, PaperMuxError> {
    laravel::task::spawn_blocking(move || {
        input.check_deadline()?;
        let text =
            std::str::from_utf8(input.bytes()).map_err(|_| PaperMuxError::InvalidDocument)?;
        parse_csv(text).ok_or(PaperMuxError::InvalidDocument)
    })
    .await
    .unwrap_or_else(|error| match error.try_into_panic() {
        // Resumed inside PaperMux's panic boundary, which reports it as
        // `ParserPanicked` without the payload.
        Ok(payload) => std::panic::resume_unwind(payload),
        Err(_) => Err(PaperMuxError::ExtractionFailed),
    })
}

/// RFC 4180 records: quoted fields may hold commas, line breaks and doubled
/// quotes. Every record must have as many fields as the header. Returns
/// `None` for malformed input, never echoing it.
fn parse_csv(text: &str) -> Option<Vec<Vec<String>>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        match (quoted, char) {
            (true, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (true, '"') => quoted = false,
            (true, char) => field.push(char),
            (false, '"') if field.is_empty() => quoted = true,
            (false, ',') => row.push(std::mem::take(&mut field)),
            (false, '\r') if chars.peek() == Some(&'\n') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            (false, char) => field.push(char),
        }
    }
    if quoted {
        return None;
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    let width = rows.first().map_or(0, Vec::len);
    rows.iter().all(|row| row.len() == width).then_some(rows)
}

/// An application that registers both drivers. It installs no AnyDoc, so it
/// must name a default driver or it will not boot.
fn configure(default_driver: &str) -> ApplicationBuilder {
    Application::configure()
        .with_env("PAPERMUX_DRIVER", default_driver)
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_services(|app| {
            app.papermux_drivers()
                .add("csv-table", CsvTable)
                .add("csv-records", CsvRecords);
        })
}

/// The application's extraction call. It names no driver, so it uses
/// whichever default the application configures.
async fn manifest(papermux: &PaperMux) -> Result<String, PaperMuxError> {
    papermux
        .bytes(MANIFEST.as_bytes(), InputFormat::Csv)
        .markdown()
        .await
}

async fn demo(default_driver: &str) -> Result<(), PaperMuxError> {
    let app = configure(default_driver).create();
    if let Err(error) = app.boot().await {
        eprintln!("The application did not boot: {error:#}");
        std::process::exit(1);
    }
    app.scope(async || {
        let papermux = laravel::resolve::<PaperMux>()
            .await
            .expect("the service is configured");
        println!("==> Default driver `{default_driver}`\n");
        println!("{}", manifest(&papermux).await?);

        if default_driver == "csv-table" {
            let formats: Vec<InputFormat> = InputFormat::ALL
                .iter()
                .copied()
                .filter(|&format| papermux.supports(format, Capability::Markdown))
                .collect();
            let records_docx =
                papermux.driver_supports("csv-records", InputFormat::Docx, Capability::Markdown)?;
            println!("==> Formats the default driver extracts: {formats:?}");
            println!("==> Does `csv-records` extract DOCX? {records_docx}\n");

            println!("==> `csv-records` for one extraction only, with its options\n");
            let records = papermux
                .bytes(MANIFEST.as_bytes(), InputFormat::Csv)
                .driver("csv-records")
                .options(RecordOptions { heading_level: 3 })
                .markdown()
                .await?;
            println!("{records}");

            println!("==> The next extraction uses the default again\n");
            println!("{}", manifest(&papermux).await?);

            // Each rejection below happens before any source is read or
            // parser runs.
            let docx = papermux.file("storage/app/minutes.docx").markdown().await;
            println!("==> A DOCX the CSV drivers do not support: {docx:?}\n");

            let level = papermux
                .bytes(MANIFEST.as_bytes(), InputFormat::Csv)
                .driver("csv-records")
                .options(RecordOptions { heading_level: 9 })
                .markdown()
                .await;
            println!("==> An option value the driver rejects: {level:?}\n");

            let misdirected = papermux
                .bytes(MANIFEST.as_bytes(), InputFormat::Csv)
                .options(RecordOptions::default())
                .markdown()
                .await;
            println!("==> `csv-records` options given to `csv-table`: {misdirected:?}\n");

            let unknown = papermux
                .bytes(MANIFEST.as_bytes(), InputFormat::Csv)
                .driver("csv-tabel")
                .markdown()
                .await;
            println!("==> An unknown driver name: {unknown:?}\n");
        }
        Ok(())
    })
    .await
}

#[tokio::main]
async fn main() -> Result<(), PaperMuxError> {
    demo("csv-table").await?;
    // Same registrations and the same `manifest` call; only the configured
    // default changes.
    demo("csv-records").await?;

    let error = configure("csv-tables").create().boot().await;
    println!(
        "==> A misspelled default stops the application from booting:\n{}",
        error.map_or_else(|error| format!("{error:#}"), |()| "it booted".into())
    );
    Ok(())
}
