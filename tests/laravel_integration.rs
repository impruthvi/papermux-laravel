//! Each Laravel entry point (a handler, a queued job and a console command)
//! extracts through the one injected `PaperMux` service and honors the
//! configured default driver. Runs with and without the `anydoc` feature.

use std::sync::Mutex;

use laravel::console::{Console, clap};
use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::queue::{Queueable, job};
use laravel::testing::prelude::*;
use papermux_laravel::{
    Driver, Input, InputFormat, PaperMux, PaperMuxConfig, PaperMuxError, PaperMuxServiceProvider,
    RegistersDrivers,
};

/// PaperMux's documented defaults, pinned so ambient `PAPERMUX_*` variables
/// cannot change what a test observes. Later `with_env` calls override them.
const PAPERMUX_DEFAULTS: [(&str, &str); 5] = [
    ("PAPERMUX_DRIVER", "anydoc"),
    ("PAPERMUX_MAX_INPUT_BYTES", "26214400"),
    ("PAPERMUX_TIMEOUT_SECONDS", "60"),
    ("PAPERMUX_ANYDOC_SLOTS", "2"),
    ("PAPERMUX_MAX_WAITING", "16"),
];

/// Prefixes the text it is given with its name.
struct Stamp(&'static str);

impl Driver for Stamp {
    type Options = ();

    fn supports(&self, _: InputFormat) -> bool {
        true
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        Ok(format!(
            "{}: {}",
            self.0,
            String::from_utf8_lossy(input.bytes())
        ))
    }
}

/// What each entry point extracted, and with which service instance.
#[derive(Default)]
struct Seen(Mutex<Vec<(&'static str, usize, String)>>);

impl Seen {
    fn record(&self, entry: &'static str, papermux: &PaperMux, markdown: String) {
        self.0
            .lock()
            .expect("not poisoned")
            .push((entry, service_id(papermux), markdown));
    }
}

fn service_id(papermux: &PaperMux) -> usize {
    std::ptr::from_ref(papermux).addr()
}

/// The extraction every entry point makes, unchanged whichever driver is the
/// default.
async fn extract(papermux: &PaperMux, rows: &str) -> Result<String, PaperMuxError> {
    papermux
        .bytes(rows.as_bytes().to_vec(), InputFormat::Csv)
        .markdown()
        .await
}

async fn handler(papermux: Inject<PaperMux>, seen: Inject<Seen>) -> laravel::Result<String> {
    let markdown = extract(&papermux, "from,handler").await?;
    seen.record("handler", &papermux, markdown.clone());
    Ok(markdown)
}

#[derive(Queueable)]
struct ExtractRows {
    rows: String,
}

#[job]
impl ExtractRows {
    async fn handle(self, papermux: Inject<PaperMux>, seen: Inject<Seen>) -> laravel::Result<()> {
        let markdown = extract(&papermux, &self.rows).await?;
        seen.record("job", &papermux, markdown);
        Ok(())
    }
}

/// Extract CSV rows given on the command line.
#[derive(clap::Parser)]
#[command(name = "papermux:rows")]
struct ExtractRowsCommand {
    /// The rows to extract.
    rows: String,
}

#[laravel::console::command]
impl ExtractRowsCommand {
    async fn handle(
        self,
        console: &mut Console,
        papermux: Inject<PaperMux>,
        seen: Inject<Seen>,
    ) -> laravel::Result<()> {
        let markdown = extract(&papermux, &self.rows).await?;
        console.line(&markdown);
        seen.record("command", &papermux, markdown);
        Ok(())
    }
}

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_services(|app| {
            app.papermux_drivers()
                .add("ledger", Stamp("ledger"))
                .add("almanac", Stamp("almanac"));
            app.instance(Seen::default());
        })
        .with_config(|config, _| {
            config.section_mut::<PaperMuxConfig>().driver = "ledger".into();
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/extract", handler);
            });
        })
        .with_commands(|commands, _| {
            commands.add::<ExtractRowsCommand>();
        })
}

/// Runs one extraction through each entry point and returns what was seen.
async fn through_every_entry_point(app: &Application) -> Vec<(&'static str, usize, String)> {
    app.get("/extract")
        .await
        .assert_ok()
        .assert_see("from,handler");
    app.job(ExtractRows {
        rows: "from,job".into(),
    })
    .await
    .assert_succeeded();
    app.command("papermux:rows from,command")
        .await
        .assert_successful()
        .assert_output_contains("from,command");

    std::mem::take(&mut app.resolve::<Seen>().await.0.lock().expect("not poisoned"))
}

fn create() -> Application {
    configure().create()
}

#[laravel::test(app = create)]
async fn handlers_jobs_and_commands_share_the_configured_service(app: Application) {
    let service = service_id(&*app.resolve::<PaperMux>().await);

    let seen = through_every_entry_point(&app).await;

    assert_eq!(
        seen,
        [
            ("handler", service, "ledger: from,handler".to_owned()),
            ("job", service, "ledger: from,job".to_owned()),
            ("command", service, "ledger: from,command".to_owned()),
        ]
    );
}

/// The same application with the default switched by a later `with_config`
/// callback, as an application overriding its earlier setting would.
fn create_with_almanac() -> Application {
    configure()
        .with_config(|config, _| {
            config.section_mut::<PaperMuxConfig>().driver = "almanac".into();
        })
        .create()
}

#[laravel::test(app = create_with_almanac)]
async fn every_entry_point_follows_a_switched_default_driver(app: Application) {
    let seen = through_every_entry_point(&app).await;

    let outputs: Vec<_> = seen
        .into_iter()
        .map(|(entry, _, markdown)| (entry, markdown))
        .collect();
    assert_eq!(
        outputs,
        [
            ("handler", "almanac: from,handler".to_owned()),
            ("job", "almanac: from,job".to_owned()),
            ("command", "almanac: from,command".to_owned()),
        ]
    );
}

/// Runs an extraction on a plain Tokio task, which carries no application
/// context, and fails the test if the extraction panics.
async fn outside_the_application_context(
    extraction: papermux_laravel::Extraction,
) -> Result<String, PaperMuxError> {
    tokio::spawn(extraction.markdown())
        .await
        .expect("an extraction outside the application context must not panic")
}

#[laravel::test(app = create)]
async fn a_file_extracts_outside_the_application_context(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/berth-manifest.csv"
    );

    let markdown = outside_the_application_context(papermux.file(path))
        .await
        .expect("a file needs no application context");

    assert!(markdown.starts_with("ledger: "), "{markdown}");
}

#[laravel::test(app = create)]
async fn a_disk_outside_the_application_context_is_unavailable(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let result = outside_the_application_context(papermux.disk("local", "manifest.csv")).await;

    assert!(
        matches!(result, Err(PaperMuxError::DiskUnavailable)),
        "{result:?}"
    );
}
