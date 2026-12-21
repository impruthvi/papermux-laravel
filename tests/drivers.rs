//! Custom drivers, driver selection and configuration, through the public API
//! of real Laravel applications. Runs with and without the `anydoc` feature.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::http::UploadedFile;
use laravel::http::client::Attachment;
use laravel::storage;
use laravel::testing::prelude::*;
use laravel::validation::Valid;
use papermux_laravel::{
    ConfigurationProblem, Driver, Input, InputFormat, PaperMux, PaperMuxConfig, PaperMuxError,
    PaperMuxServiceProvider, RegistersDrivers,
};
use tokio::sync::watch;

/// PaperMux's documented defaults, pinned so ambient `PAPERMUX_*` variables
/// cannot change what a test observes. Later `with_env` calls override them.
const PAPERMUX_DEFAULTS: [(&str, &str); 5] = [
    ("PAPERMUX_DRIVER", "anydoc"),
    ("PAPERMUX_MAX_INPUT_BYTES", "26214400"),
    ("PAPERMUX_TIMEOUT_SECONDS", "60"),
    ("PAPERMUX_ANYDOC_SLOTS", "2"),
    ("PAPERMUX_MAX_WAITING", "16"),
];

/// What a driver was handed for one extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    driver: &'static str,
    format: InputFormat,
    bytes: Vec<u8>,
}

/// Every driver invocation in one application, in order.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<Call>>>);

impl Calls {
    fn take(&self) -> Vec<Call> {
        std::mem::take(&mut self.0.lock().expect("not poisoned"))
    }

    fn drivers(&self) -> Vec<&'static str> {
        self.take().into_iter().map(|call| call.driver).collect()
    }
}

/// A driver that records its input and renders the text it was given under
/// its own name, so a result shows which driver produced it.
struct Recording {
    name: &'static str,
    calls: Calls,
}

impl Driver for Recording {
    type Options = ();

    fn supports(&self, _: InputFormat) -> bool {
        true
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        let call = Call {
            driver: self.name,
            format: input.format(),
            bytes: input.bytes().to_vec(),
        };
        self.calls.0.lock().expect("not poisoned").push(call);
        Ok(format!(
            "# {}\n\n{}",
            self.name,
            String::from_utf8_lossy(&input.into_bytes())
        ))
    }
}

fn recording(name: &'static str, calls: &Calls) -> Recording {
    Recording {
        name,
        calls: calls.clone(),
    }
}

/// An application with two recording drivers, `ledger` and `almanac`, and
/// `ledger` as its default driver.
fn configure(calls: &Calls) -> ApplicationBuilder {
    let calls = calls.clone();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_env("PAPERMUX_DRIVER", "ledger")
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_services(move |app| {
            app.papermux_drivers()
                .add("ledger", recording("ledger", &calls))
                .add("almanac", recording("almanac", &calls));
            app.instance(calls.clone());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/extract", extract_upload);
            });
        })
}

fn create() -> Application {
    configure(&Calls::default()).create()
}

#[laravel::input]
#[validate(anyone)]
struct DocumentUpload {
    #[validate(required)]
    document: UploadedFile,
}

async fn extract_upload(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    Ok(papermux.upload(form.document).markdown().await?)
}

const ROWS: &[u8] = b"tide,height\nmorning,1.4\n";

/// The one supported extraction call these tests switch drivers under.
async fn tide_table(papermux: &PaperMux) -> Result<String, PaperMuxError> {
    papermux.bytes(ROWS, InputFormat::Csv).markdown().await
}

fn configuration_problem(error: &laravel::Error) -> &ConfigurationProblem {
    match error.downcast_ref::<PaperMuxError>() {
        Some(PaperMuxError::InvalidConfiguration { problem }) => problem,
        _ => panic!("expected a configuration problem: {error:#}"),
    }
}

async fn boot_problem(builder: ApplicationBuilder) -> (ConfigurationProblem, String) {
    let error = builder
        .create()
        .boot()
        .await
        .expect_err("the application must not boot");
    (configuration_problem(&error).clone(), format!("{error:#}"))
}

// Configuration

#[laravel::test]
async fn the_configured_custom_driver_receives_bounded_bytes_and_the_resolved_format() {
    let calls = Calls::default();
    let papermux = configure(&calls).create().resolve::<PaperMux>().await;

    let markdown = tide_table(&papermux)
        .await
        .expect("the custom driver extracts it");

    assert_eq!(markdown, "# ledger\n\ntide,height\nmorning,1.4\n");
    assert_eq!(
        calls.take(),
        [Call {
            driver: "ledger",
            format: InputFormat::Csv,
            bytes: ROWS.to_vec(),
        }]
    );
}

#[laravel::test]
async fn the_default_driver_can_be_configured_in_rust() {
    let calls = Calls::default();
    let app = configure(&calls)
        .with_config(|config, _| {
            config.section_mut::<PaperMuxConfig>().driver = "almanac".into();
        })
        .create();

    let markdown = tide_table(&*app.resolve::<PaperMux>().await)
        .await
        .expect("extracts");

    assert!(markdown.starts_with("# almanac"), "{markdown}");
    assert_eq!(calls.drivers(), ["almanac"]);
}

#[laravel::test]
async fn switching_the_default_driver_needs_no_change_to_the_extraction_call() {
    let calls = Calls::default();
    let ledger = configure(&calls).create();
    let almanac = configure(&calls)
        .with_env("PAPERMUX_DRIVER", "almanac")
        .create();

    let from_ledger = tide_table(&*ledger.resolve::<PaperMux>().await)
        .await
        .expect("extracts");
    let from_almanac = tide_table(&*almanac.resolve::<PaperMux>().await)
        .await
        .expect("extracts");

    assert!(from_ledger.starts_with("# ledger"), "{from_ledger}");
    assert!(from_almanac.starts_with("# almanac"), "{from_almanac}");
    assert_eq!(calls.drivers(), ["ledger", "almanac"]);
}

#[laravel::test]
async fn the_section_defaults_to_anydoc_and_twenty_five_mebibytes() {
    let config = PaperMuxConfig::default();

    assert_eq!(config.driver, "anydoc");
    assert_eq!(config.max_input_bytes, 25 * 1024 * 1024);
    assert_eq!(config.max_input_bytes, PaperMux::DEFAULT_INPUT_SIZE_LIMIT);
}

#[laravel::test]
async fn the_section_is_discovered_from_the_environment() {
    let app = configure(&Calls::default())
        .with_env("PAPERMUX_MAX_INPUT_BYTES", "4096")
        .create();

    let config = app.config().section::<PaperMuxConfig>();

    assert_eq!(config.driver, "ledger");
    assert_eq!(config.max_input_bytes, 4096);
}

#[laravel::test]
async fn the_configured_input_size_limit_applies_to_every_extraction() {
    let calls = Calls::default();
    let papermux = configure(&calls)
        .with_env("PAPERMUX_MAX_INPUT_BYTES", "8")
        .create()
        .resolve::<PaperMux>()
        .await;

    let exact = papermux
        .bytes(b"12345678".as_slice(), InputFormat::Csv)
        .markdown()
        .await;
    let over = papermux
        .bytes(b"123456789".as_slice(), InputFormat::Csv)
        .max_input_bytes(1024)
        .markdown()
        .await;

    assert!(exact.is_ok(), "{exact:?}");
    assert!(
        matches!(over, Err(PaperMuxError::InputTooLarge { limit: 8 })),
        "a request cannot raise the application's limit: {over:?}"
    );
    assert_eq!(calls.drivers(), ["ledger"]);
}

#[laravel::test]
async fn an_unknown_configured_default_stops_the_application_from_booting() {
    let (problem, message) =
        boot_problem(configure(&Calls::default()).with_env("PAPERMUX_DRIVER", "ledgr")).await;

    assert_eq!(
        problem,
        ConfigurationProblem::UnknownDefaultDriver {
            name: "ledgr".into()
        }
    );
    assert!(message.contains("`ledgr`"), "{message}");
    assert!(message.contains("PAPERMUX_DRIVER"), "{message}");
    assert!(message.contains("PaperMuxServiceProvider"), "{message}");
}

#[laravel::test]
async fn a_zero_input_size_limit_stops_the_application_from_booting() {
    let (problem, message) =
        boot_problem(configure(&Calls::default()).with_env("PAPERMUX_MAX_INPUT_BYTES", "0")).await;

    assert_eq!(problem, ConfigurationProblem::InvalidInputSizeLimit);
    assert!(message.contains("PAPERMUX_MAX_INPUT_BYTES"), "{message}");
}

#[test]
fn an_unparseable_input_size_limit_stops_the_application_from_starting() {
    let builder = configure(&Calls::default()).with_env("PAPERMUX_MAX_INPUT_BYTES", "25MB");

    // Laravel validates the environment when the application is created,
    // before any provider boots.
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| builder.create()))
        .expect_err("the application must not start");

    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(message.contains("PAPERMUX_MAX_INPUT_BYTES"), "{message}");
}

// Registration

#[laravel::test]
async fn invalid_driver_names_stop_the_application_from_booting() {
    let too_long = "a".repeat(65);
    for name in [
        "",
        "Ledger",
        "tide ledger",
        "-ledger",
        "ledger.v2",
        &too_long,
    ] {
        let calls = Calls::default();
        let registered = name.to_owned();
        let builder = configure(&calls).with_services(move |app| {
            app.papermux_drivers()
                .add(registered.clone(), recording("bad", &calls));
        });

        let (problem, _) = boot_problem(builder).await;

        assert_eq!(
            problem,
            ConfigurationProblem::InvalidDriverName { name: name.into() },
            "{name:?}"
        );
    }
}

#[laravel::test]
async fn accepted_driver_names_include_digits_dashes_and_underscores() {
    let calls = Calls::default();
    let longest = "a".repeat(64);
    let names = ["ocr-2", "tide_ledger", "9lives", longest.as_str()];
    let builder = {
        let calls = calls.clone();
        let names = names.map(str::to_owned);
        configure(&calls).with_services(move |app| {
            for name in &names {
                app.papermux_drivers()
                    .add(name.clone(), recording("named", &calls));
            }
        })
    };
    let papermux = builder.create().resolve::<PaperMux>().await;

    for name in names {
        papermux
            .bytes(ROWS, InputFormat::Csv)
            .driver(name)
            .markdown()
            .await
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    }
    assert_eq!(calls.drivers(), ["named"; 4]);
}

#[laravel::test]
async fn a_duplicate_driver_name_stops_the_application_from_booting() {
    let calls = Calls::default();
    let builder = configure(&calls).with_services(move |app| {
        app.papermux_drivers()
            .add("almanac", recording("impostor", &calls));
    });

    let (problem, message) = boot_problem(builder).await;

    assert_eq!(
        problem,
        ConfigurationProblem::DuplicateDriver {
            name: "almanac".into()
        }
    );
    assert!(message.contains("more than once"), "{message}");
}

#[laravel::test]
async fn a_built_in_driver_name_cannot_be_registered() {
    for name in ["anydoc", "liteparse"] {
        let calls = Calls::default();
        let builder = configure(&calls).with_services(move |app| {
            app.papermux_drivers()
                .add(name, recording("impostor", &calls));
        });

        let (problem, message) = boot_problem(builder).await;

        assert_eq!(
            problem,
            ConfigurationProblem::ReservedDriverName { name: name.into() }
        );
        assert!(message.contains("reserved"), "{message}");
    }
}

#[laravel::test]
async fn a_package_provider_can_register_a_driver() {
    struct ScannerServiceProvider(Calls);

    impl laravel::foundation::ServiceProvider for ScannerServiceProvider {
        fn register(&self, app: &mut laravel::container::Registrar) {
            app.papermux_drivers()
                .add("scanner", recording("scanner", &self.0));
        }
    }

    let calls = Calls::default();
    let provider = ScannerServiceProvider(calls.clone());
    let papermux = configure(&calls)
        .with_providers(move |providers| {
            providers.add(provider);
        })
        .with_env("PAPERMUX_DRIVER", "scanner")
        .create()
        .resolve::<PaperMux>()
        .await;

    tide_table(&papermux).await.expect("extracts");

    assert_eq!(calls.drivers(), ["scanner"]);
}

#[laravel::test]
async fn applications_do_not_share_drivers_or_configuration() {
    let north_calls = Calls::default();
    let south_calls = Calls::default();
    let builder = |name: &'static str, calls: &Calls| {
        let calls = calls.clone();
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_envs(PAPERMUX_DEFAULTS)
            .with_providers(|providers| {
                providers.add(PaperMuxServiceProvider);
            })
            .with_services(move |app| {
                app.papermux_drivers().add(name, recording(name, &calls));
            })
            .with_config(move |config, _| {
                config.section_mut::<PaperMuxConfig>().driver = name.into();
            })
    };
    let north = builder("north", &north_calls).create();
    let south = builder("south", &south_calls).create();

    let north = north.resolve::<PaperMux>().await;
    let south = south.resolve::<PaperMux>().await;
    let crossed = north
        .bytes(ROWS, InputFormat::Csv)
        .driver("south")
        .markdown()
        .await;
    tide_table(&north).await.expect("extracts");
    tide_table(&south).await.expect("extracts");

    assert!(
        matches!(crossed, Err(PaperMuxError::UnknownDriver)),
        "{crossed:?}"
    );
    assert_eq!(north_calls.drivers(), ["north"]);
    assert_eq!(south_calls.drivers(), ["south"]);
}

// Per-extraction selection

#[laravel::test]
async fn an_override_applies_to_one_extraction_and_leaves_the_default_unchanged() {
    let calls = Calls::default();
    let papermux = configure(&calls).create().resolve::<PaperMux>().await;

    let overridden = papermux
        .bytes(ROWS, InputFormat::Csv)
        .driver("almanac")
        .markdown()
        .await
        .expect("extracts");
    let later = tide_table(&papermux).await.expect("extracts");

    assert!(overridden.starts_with("# almanac"), "{overridden}");
    assert!(later.starts_with("# ledger"), "{later}");
    assert_eq!(calls.drivers(), ["almanac", "ledger"]);
}

#[laravel::test]
async fn an_override_chains_with_format_and_size_overrides_in_any_order() {
    let calls = Calls::default();
    let papermux = configure(&calls).create().resolve::<PaperMux>().await;
    let document = b"PK\x03\x04 a package".as_slice();

    papermux
        .bytes(document, InputFormat::Csv)
        .driver("almanac")
        .format(InputFormat::Docx)
        .max_input_bytes(64)
        .markdown()
        .await
        .expect("extracts");
    let too_large = papermux
        .bytes(document, InputFormat::Docx)
        .max_input_bytes(4)
        .driver("almanac")
        .markdown()
        .await;

    assert!(
        matches!(too_large, Err(PaperMuxError::InputTooLarge { limit: 4 })),
        "{too_large:?}"
    );
    assert_eq!(
        calls.take(),
        [Call {
            driver: "almanac",
            format: InputFormat::Docx,
            bytes: document.to_vec(),
        }]
    );
}

#[laravel::test]
async fn the_last_selected_driver_wins() {
    let calls = Calls::default();
    let papermux = configure(&calls).create().resolve::<PaperMux>().await;

    papermux
        .bytes(ROWS, InputFormat::Csv)
        .driver("nowhere")
        .driver("almanac")
        .markdown()
        .await
        .expect("extracts");

    assert_eq!(calls.drivers(), ["almanac"]);
}

#[laravel::test]
async fn an_unknown_driver_is_rejected_before_any_source_is_read() {
    let calls = Calls::default();
    let papermux = configure(&calls).create().resolve::<PaperMux>().await;

    let file = papermux
        // A missing file would be reported missing if it were opened.
        .file(concat!(env!("CARGO_TARGET_TMPDIR"), "/absent.csv"))
        .driver("nowhere")
        .markdown()
        .await;
    let disk = papermux
        // An undefined disk would be reported unavailable if looked up.
        .disk("archive", "reports/absent.csv")
        .driver("nowhere")
        .markdown()
        .await;
    let bytes = papermux
        .bytes(ROWS, InputFormat::Csv)
        .driver("nowhere")
        .markdown()
        .await;

    for result in [file, disk, bytes] {
        assert!(
            matches!(result, Err(PaperMuxError::UnknownDriver)),
            "{result:?}"
        );
    }
    assert_eq!(calls.drivers(), Vec::<&str>::new());
}

#[laravel::test]
async fn an_unknown_driver_error_is_safe_to_show() {
    let error = PaperMuxError::UnknownDriver;

    assert_eq!(
        error.to_string(),
        "The extraction driver is not registered."
    );
}

#[cfg(feature = "anydoc")]
#[laravel::test(app = create)]
async fn the_built_in_anydoc_driver_can_be_selected_beside_custom_drivers(app: Application) {
    let calls = app.resolve::<Calls>().await;
    let papermux = app.resolve::<PaperMux>().await;

    let markdown = papermux
        .bytes(ROWS, InputFormat::Csv)
        .driver("anydoc")
        .markdown()
        .await
        .expect("AnyDoc extracts CSV");

    assert!(markdown.contains("morning"), "{markdown}");
    assert!(!markdown.starts_with("# ledger"), "{markdown}");
    assert_eq!(calls.drivers(), Vec::<&str>::new());
}

#[cfg(not(feature = "anydoc"))]
#[laravel::test]
async fn a_compiled_out_built_in_driver_is_unavailable_before_any_source_is_read() {
    let calls = Calls::default();
    let papermux = configure(&calls).create().resolve::<PaperMux>().await;

    let error = papermux
        .file(concat!(env!("CARGO_TARGET_TMPDIR"), "/absent.docx"))
        .driver("anydoc")
        .markdown()
        .await
        .expect_err("AnyDoc is not compiled in");

    assert!(
        matches!(error, PaperMuxError::DriverUnavailable),
        "{error:?}"
    );
    assert_eq!(calls.drivers(), Vec::<&str>::new());
}

/// Drivers that each wait until `parties` extractions are inside a driver at
/// once, so finishing proves the extractions overlapped. Later calls, once
/// that many have arrived, pass straight through.
struct Rendezvous {
    name: &'static str,
    arrived: watch::Sender<usize>,
    parties: usize,
}

impl Driver for Rendezvous {
    type Options = ();

    fn supports(&self, _: InputFormat) -> bool {
        true
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        self.arrived.send_modify(|arrived| *arrived += 1);
        self.arrived
            .subscribe()
            .wait_for(|arrived| *arrived >= self.parties)
            .await
            .expect("the sender outlives the driver");
        Ok(format!(
            "{}:{}",
            self.name,
            String::from_utf8_lossy(input.bytes())
        ))
    }
}

#[laravel::test]
async fn overlapping_extractions_keep_their_own_driver_selection() {
    let arrived = watch::Sender::new(0);
    let papermux = {
        let arrived = arrived.clone();
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_envs(PAPERMUX_DEFAULTS)
            .with_env("PAPERMUX_DRIVER", "harbor")
            .with_providers(|providers| {
                providers.add(PaperMuxServiceProvider);
            })
            .with_services(move |app| {
                for name in ["harbor", "north", "south"] {
                    app.papermux_drivers().add(
                        name,
                        Rendezvous {
                            name,
                            arrived: arrived.clone(),
                            parties: 3,
                        },
                    );
                }
            })
            .create()
            .resolve::<PaperMux>()
            .await
    };
    let extract = |text: &'static str, driver: Option<&str>| {
        let extraction = papermux.bytes(text.as_bytes(), InputFormat::Csv);
        match driver {
            Some(name) => extraction.driver(name),
            None => extraction,
        }
        .markdown()
    };

    // The rendezvous makes the overlap certain; the timeout only turns a
    // regression into a failure instead of a hang.
    let (north, unqualified, south) = laravel::task::timeout(Duration::from_secs(30), async {
        tokio::join!(
            extract("a", Some("north")),
            extract("b", None),
            extract("c", Some("south")),
        )
    })
    .await
    .expect("all three extractions were inside a driver at once");
    let later = extract("d", None).await;

    assert_eq!(north.expect("extracts"), "north:a");
    assert_eq!(unqualified.expect("extracts"), "harbor:b");
    assert_eq!(south.expect("extracts"), "south:c");
    assert_eq!(later.expect("extracts"), "harbor:d");
    assert_eq!(*arrived.borrow(), 4);
}

// Sources reach custom drivers resolved and bounded

#[laravel::test(app = create)]
async fn a_local_file_reaches_a_custom_driver_with_its_inferred_format(app: Application) {
    let calls = app.resolve::<Calls>().await;
    let papermux = app.resolve::<PaperMux>().await;
    let path = format!(
        "{}/tests/fixtures/berth-manifest.csv",
        env!("CARGO_MANIFEST_DIR")
    );

    papermux.file(&path).markdown().await.expect("extracts");

    let expected = std::fs::read(&path).expect("the fixture exists");
    assert_eq!(
        calls.take(),
        [Call {
            driver: "ledger",
            format: InputFormat::Csv,
            bytes: expected,
        }]
    );
}

#[laravel::test(app = create)]
async fn a_stored_object_reaches_a_custom_driver_with_its_inferred_format(app: Application) {
    let calls = app.resolve::<Calls>().await;
    let local = storage::fake("local").expect("the disk is faked");
    local
        .put("exports/tides.csv", ROWS.to_vec())
        .await
        .expect("stored");

    app.resolve::<PaperMux>()
        .await
        .disk("local", "exports/tides.csv")
        .driver("almanac")
        .markdown()
        .await
        .expect("extracts");

    assert_eq!(
        calls.take(),
        [Call {
            driver: "almanac",
            format: InputFormat::Csv,
            bytes: ROWS.to_vec(),
        }]
    );
}

#[laravel::test]
async fn an_upload_reaches_a_custom_driver_through_a_handler() {
    let calls = Calls::default();
    let app = configure(&calls).create();

    let response = app
        .post("/extract")
        .attach("document", Attachment::from_data(ROWS, "tides.CSV"))
        .await;

    response.assert_ok();
    assert_eq!(response.text(), "# ledger\n\ntide,height\nmorning,1.4\n");
    assert_eq!(
        calls.take(),
        [Call {
            driver: "ledger",
            format: InputFormat::Csv,
            bytes: ROWS.to_vec(),
        }]
    );
}

#[laravel::test]
async fn contradicted_input_never_reaches_a_custom_driver() {
    let calls = Calls::default();
    let papermux = configure(&calls).create().resolve::<PaperMux>().await;

    let mismatch = papermux
        .bytes(b"%PDF-1.7 not a sheet".as_slice(), InputFormat::Csv)
        .markdown()
        .await;
    let unsupported = papermux.file("notes.txt").markdown().await;

    assert!(
        matches!(mismatch, Err(PaperMuxError::InvalidInput { .. })),
        "{mismatch:?}"
    );
    assert!(
        matches!(unsupported, Err(PaperMuxError::UnsupportedFormat)),
        "{unsupported:?}"
    );
    assert_eq!(calls.drivers(), Vec::<&str>::new());
}

#[laravel::test]
async fn diagnostics_show_driver_names_but_never_document_contents() {
    let calls = Calls::default();
    let papermux = configure(&calls).create().resolve::<PaperMux>().await;

    let service = format!("{papermux:?}");
    let extraction = format!(
        "{:?}",
        papermux
            .bytes(b"secret-ledger-row".as_slice(), InputFormat::Csv)
            .driver("almanac")
    );

    assert!(service.contains("ledger"), "{service}");
    assert!(extraction.contains("almanac"), "{extraction}");
    assert!(!extraction.contains("secret"), "{extraction}");
}
