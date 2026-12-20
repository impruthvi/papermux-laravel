use laravel::testing::prelude::*;
use laravel::{
    container::Inject,
    http::{UploadedFile, client::Attachment},
    storage,
    validation::Valid,
};
use papermux_laravel::{
    Block, BlockKind, Capability, Content, Document, DocumentDriver, Driver, Input, InputFormat,
    OptionsProblem, PaperMux, PaperMuxError, PaperMuxServiceProvider, RegistersDrivers,
};
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Ledger {
    calls: Arc<Mutex<Vec<Capability>>>,
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

struct Label(&'static str);
impl Default for Label {
    fn default() -> Self {
        Self("Report")
    }
}

impl Driver for Ledger {
    type Options = Label;
    fn supports(&self, format: InputFormat) -> bool {
        matches!(format, InputFormat::Csv | InputFormat::Pdf)
    }
    fn validate(&self, label: &Label, _: InputFormat) -> Result<(), OptionsProblem> {
        if label.0.is_empty() {
            Err(OptionsProblem::InvalidValue { option: "label" })
        } else {
            Ok(())
        }
    }
    async fn markdown(&self, _: Input, label: &Label) -> Result<String, PaperMuxError> {
        self.calls.lock().unwrap().push(Capability::Markdown);
        Ok(format!("# {}", label.0))
    }
}

impl DocumentDriver for Ledger {
    fn supports_document(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }
    async fn document(&self, input: Input, label: &Label) -> Result<Document, PaperMuxError> {
        self.calls.lock().unwrap().push(Capability::Document);
        match input.bytes() {
            b"panic" => panic!("private document"),
            b"hold" => {
                self.started.notify_one();
                self.release.notified().await;
            }
            b"pages" => {
                return Ok(Document::new(
                    InputFormat::Pdf,
                    Content::Paginated(vec![papermux_laravel::Page {
                        number: 0,
                        blocks: vec![],
                    }]),
                ));
            }
            b"wrong" => {
                return Ok(Document::new(
                    InputFormat::Pdf,
                    Content::Paginated(vec![
                        papermux_laravel::Page {
                            number: 1,
                            blocks: vec![],
                        },
                        papermux_laravel::Page {
                            number: 2,
                            blocks: vec![Block::new(BlockKind::Text("Tides".into()))],
                        },
                    ]),
                ));
            }
            _ => {}
        }
        let text = String::from_utf8_lossy(input.bytes()).into_owned();
        let mut document = Document::new(
            input.format(),
            Content::Continuous(vec![Block::new(BlockKind::Paragraph(text))]),
        );
        document.title = Some(label.0.into());
        Ok(document)
    }
}

fn create() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs([
            ("PAPERMUX_DRIVER", "ledger"),
            ("PAPERMUX_MAX_INPUT_BYTES", "4096"),
            ("PAPERMUX_TIMEOUT_SECONDS", "10"),
            ("PAPERMUX_ANYDOC_SLOTS", "2"),
            ("PAPERMUX_MAX_WAITING", "0"),
        ])
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_services(|app| {
            let ledger = Ledger::default();
            app.papermux_drivers()
                .add("legacy", Ledger::default())
                .add_document_driver("ledger", ledger.clone());
            app.instance(ledger);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/document", upload);
            });
        })
        .create()
}

#[laravel::test(app = create)]
async fn results_cannot_replace_the_resolved_format_or_return_zero_based_pages(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    let document = service
        .bytes(b"wrong".to_vec(), InputFormat::Csv)
        .document()
        .await
        .unwrap();
    assert_eq!(document.format, InputFormat::Csv);
    assert_eq!(document.page_count(), Some(2));
    assert!(matches!(
        service
            .bytes(b"pages".to_vec(), InputFormat::Csv)
            .document()
            .await,
        Err(PaperMuxError::ExtractionFailed)
    ));
}

#[laravel::test(app = create)]
async fn document_panics_release_capacity_and_timeouts_keep_it_until_completion(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    let ledger = app.resolve::<Ledger>().await;
    assert!(matches!(
        service
            .bytes(b"panic".to_vec(), InputFormat::Csv)
            .document()
            .await,
        Err(PaperMuxError::ParserPanicked)
    ));
    tokio::time::pause();
    let held = tokio::spawn(service.bytes(b"hold".to_vec(), InputFormat::Csv).document());
    tokio::time::timeout(std::time::Duration::from_secs(1), ledger.started.notified())
        .await
        .expect("document started");
    tokio::time::advance(std::time::Duration::from_secs(11)).await;
    assert!(matches!(held.await.unwrap(), Err(PaperMuxError::Timeout)));
    let next = service.bytes(b"next".to_vec(), InputFormat::Csv);
    assert!(matches!(
        next.clone().markdown().await,
        Err(PaperMuxError::Overloaded)
    ));
    ledger.release.notify_one();
    tokio::task::yield_now().await;
    assert_eq!(next.markdown().await.unwrap(), "# Report");
}

#[laravel::input]
#[validate(anyone)]
struct Upload {
    #[validate(required)]
    document: UploadedFile,
}

async fn upload(service: Inject<PaperMux>, Valid(form): Valid<Upload>) -> laravel::Result<String> {
    let document = service.upload(form.document).document().await?;
    Ok(serde_json::to_string(&document)?)
}

#[laravel::test(app = create)]
async fn support_and_options_are_checked_before_reading(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    assert!(service.supports(InputFormat::Csv, Capability::Document));
    assert!(!service.supports(InputFormat::Pdf, Capability::Document));
    assert!(service.supports(InputFormat::Pdf, Capability::Markdown));
    assert!(
        !service
            .driver_supports("legacy", InputFormat::Csv, Capability::Document)
            .unwrap()
    );
    let missing = service.file("absent.csv");
    assert!(matches!(
        missing.clone().driver("unknown").document().await,
        Err(PaperMuxError::UnknownDriver)
    ));
    assert!(matches!(
        missing.clone().format(InputFormat::Docx).document().await,
        Err(PaperMuxError::UnsupportedFormat)
    ));
    assert!(matches!(
        missing
            .clone()
            .format(InputFormat::Pdf)
            .options(())
            .document()
            .await,
        Err(PaperMuxError::UnsupportedCapability)
    ));
    assert!(matches!(
        missing.clone().driver("legacy").document().await,
        Err(PaperMuxError::UnsupportedCapability)
    ));
    assert!(matches!(
        missing.clone().options(()).document().await,
        Err(PaperMuxError::InvalidOptions {
            problem: OptionsProblem::Mismatched
        })
    ));
    assert!(matches!(
        missing.options(Label("")).document().await,
        Err(PaperMuxError::InvalidOptions {
            problem: OptionsProblem::InvalidValue { option: "label" }
        })
    ));
    assert!(
        app.resolve::<Ledger>()
            .await
            .calls
            .lock()
            .unwrap()
            .is_empty()
    );
}

#[laravel::test(app = create)]
async fn paths_disks_and_uploads_use_the_same_bounded_input(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/berth-manifest.csv");
    let bytes = std::fs::read(&path).unwrap();
    let disk = storage::fake("local").unwrap();
    disk.put("manifest", bytes.clone()).await.unwrap();
    let expected = service.file(path).document().await.unwrap();
    assert_eq!(expected.title.as_deref(), Some("Report"));
    let stored = service.disk("local", "manifest").format(InputFormat::Csv);
    assert_eq!(stored.clone().document().await.unwrap(), expected);
    assert!(matches!(
        stored.max_input_bytes(1).document().await,
        Err(PaperMuxError::InputTooLarge { limit: 1 })
    ));
    let response = app
        .post("/document")
        .attach("document", Attachment::from_data(bytes, "manifest.CSV"))
        .await;
    response.assert_ok();
    assert_eq!(response.text(), serde_json::to_string(&expected).unwrap());
    assert!(matches!(
        service
            .bytes(vec![0; 4097], InputFormat::Csv)
            .max_input_bytes(8192)
            .document()
            .await,
        Err(PaperMuxError::InputTooLarge { limit: 4096 })
    ));
    assert!(matches!(
        service
            .bytes(b"%PDF-1.7 wrong".to_vec(), InputFormat::Csv)
            .document()
            .await,
        Err(PaperMuxError::InvalidInput { .. })
    ));
}

#[laravel::test(app = create)]
async fn both_operations_share_options_but_run_independently(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    let ledger = app.resolve::<Ledger>().await;
    let request = service
        .bytes(b"low,1".to_vec(), InputFormat::Csv)
        .options(Label("Tides"));
    let document = request.clone().document().await.unwrap();
    assert_eq!(document.format, InputFormat::Csv);
    assert_eq!(document.title.as_deref(), Some("Tides"));
    assert_eq!(
        document.content,
        Content::Continuous(vec![Block::new(BlockKind::Paragraph("low,1".into()))])
    );
    assert_eq!(*ledger.calls.lock().unwrap(), [Capability::Document]);
    assert_eq!(request.markdown().await.unwrap(), "# Tides");
    assert_eq!(
        *ledger.calls.lock().unwrap(),
        [Capability::Document, Capability::Markdown]
    );
}
