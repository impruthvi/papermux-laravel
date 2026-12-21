use crate::{Driver, Input, InputFormat, InvalidInputReason, PaperMuxError};
use liteparse::conversion::guess_extension_from_data;
use liteparse::{LiteParseConfig, OutputFormat, types::PdfInput};

pub(crate) struct LiteParse;

pub(crate) fn ensure_ready() -> Result<(), PaperMuxError> {
    static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *READY.get_or_init(|| liteparse_pdfium::Library::try_init().map(drop).is_ok()) {
        Ok(())
    } else {
        Err(PaperMuxError::DriverUnavailable)
    }
}

impl Driver for LiteParse {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Pdf
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        crate::extraction::spawn_blocking(move || {
            input.check_deadline()?;
            if guess_extension_from_data(input.bytes()).as_deref() != Some("pdf") {
                return Err(PaperMuxError::InvalidInput {
                    reason: InvalidInputReason::FormatMismatch,
                });
            }
            ensure_ready()?;
            let parser = liteparse::LiteParse::new(LiteParseConfig {
                output_format: OutputFormat::Markdown,
                ocr_enabled: false,
                ocr_server_url: None,
                table_model: None,
                num_workers: 1,
                quiet: true,
                ..Default::default()
            });
            input.check_deadline()?;
            tokio::runtime::Handle::current()
                .block_on(parser.parse_input(PdfInput::Bytes(input.into_bytes())))
                .map(|result| result.text)
                .map_err(|_| PaperMuxError::ExtractionFailed)
        })
        .await
        .unwrap_or_else(|error| match error.try_into_panic() {
            Ok(payload) => std::panic::resume_unwind(payload),
            Err(_) => Err(PaperMuxError::ExtractionFailed),
        })
    }
}
