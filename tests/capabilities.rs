//! Capability discovery, typed driver options and validation before parsing,
//! through the public API of real Laravel applications. Runs with and
//! without the `anydoc` feature.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use papermux_laravel::{
    Capability, Driver, Input, InputFormat, OptionsProblem, PaperMux, PaperMuxConfig,
    PaperMuxError, PaperMuxServiceProvider, RegistersDrivers,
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

/// One parser invocation: which driver ran, on what, with which options.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    driver: &'static str,
    format: InputFormat,
    options: String,
}

#[laravel::test]
async fn liteparse_offers_only_pdfs_when_compiled() {
    let service = configure(&Calls::default())
        .create()
        .resolve::<PaperMux>()
        .await;
    let pdf = service.driver_supports("liteparse", InputFormat::Pdf, Capability::Markdown);
    if cfg!(feature = "liteparse") {
        assert!(matches!(pdf, Ok(true)), "{pdf:?}");
        assert!(matches!(
            service.driver_supports("liteparse", InputFormat::Pdf, Capability::Document),
            Ok(true)
        ));
        assert!(matches!(
            service.driver_supports("liteparse", InputFormat::Docx, Capability::Document),
            Ok(false)
        ));
        assert!(matches!(
            service
                .disk("absent", "crew.docx")
                .driver("liteparse")
                .document()
                .await,
            Err(PaperMuxError::UnsupportedFormat)
        ));
        assert!(matches!(
            service
                .disk("absent", "crew.docx")
                .driver("liteparse")
                .markdown()
                .await,
            Err(PaperMuxError::UnsupportedFormat)
        ));
    } else {
        assert!(matches!(pdf, Err(PaperMuxError::DriverUnavailable)));
    }
}

#[cfg(feature = "liteparse")]
#[laravel::test]
async fn a_pdf_marker_in_other_content_cannot_trigger_conversion() {
    let service = configure(&Calls::default())
        .create()
        .resolve::<PaperMux>()
        .await;
    let input = || {
        service
            .bytes(
                b"{\\rtf1 text mentioning %PDF-1.7}".to_vec(),
                InputFormat::Pdf,
            )
            .driver("liteparse")
    };
    for error in [
        input().markdown().await.unwrap_err(),
        input().document().await.unwrap_err(),
    ] {
        assert!(
            matches!(
                error,
                PaperMuxError::InvalidInput {
                    reason: papermux_laravel::InvalidInputReason::FormatMismatch
                }
            ),
            "{error:?}"
        );
    }
}

/// Every parser invocation in one application, in order.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<Call>>>);

impl Calls {
    fn record(&self, call: Call) {
        self.0.lock().expect("not poisoned").push(call);
    }

    fn take(&self) -> Vec<Call> {
        std::mem::take(&mut self.0.lock().expect("not poisoned"))
    }
}

/// `sheets` options: a field delimiter, which only CSV has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SheetOptions {
    delimiter: Option<char>,
}

/// `pages` options: where to start, and a password for protected documents.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PageOptions {
    first_page: u32,
    password: Option<String>,
}

impl Default for PageOptions {
    fn default() -> Self {
        Self {
            first_page: 1,
            password: None,
        }
    }
}

/// Extracts spreadsheets: CSV and XLSX only.
struct Sheets(Calls);

impl Driver for Sheets {
    type Options = SheetOptions;

    fn supports(&self, format: InputFormat) -> bool {
        matches!(format, InputFormat::Csv | InputFormat::Xlsx)
    }

    fn validate(&self, options: &SheetOptions, format: InputFormat) -> Result<(), OptionsProblem> {
        match options.delimiter {
            Some(delimiter) if format != InputFormat::Csv || matches!(delimiter, '"' | '\n') => {
                Err(OptionsProblem::InvalidValue {
                    option: "delimiter",
                })
            }
            _ => Ok(()),
        }
    }

    async fn markdown(
        &self,
        input: Input,
        options: &SheetOptions,
    ) -> Result<String, PaperMuxError> {
        self.0.record(Call {
            driver: "sheets",
            format: input.format(),
            options: format!("{options:?}"),
        });
        Ok(format!("sheets:{}", String::from_utf8_lossy(input.bytes())))
    }
}

/// Extracts paginated documents: PDF and DOCX only.
struct Pages(Calls);

impl Driver for Pages {
    type Options = PageOptions;

    fn supports(&self, format: InputFormat) -> bool {
        matches!(format, InputFormat::Pdf | InputFormat::Docx)
    }

    fn validate(&self, options: &PageOptions, _: InputFormat) -> Result<(), OptionsProblem> {
        if options.first_page == 0 {
            return Err(OptionsProblem::InvalidValue {
                option: "first_page",
            });
        }
        Ok(())
    }

    async fn markdown(&self, input: Input, options: &PageOptions) -> Result<String, PaperMuxError> {
        self.0.record(Call {
            driver: "pages",
            format: input.format(),
            options: format!("{options:?}"),
        });
        Ok(format!("pages:{}", input.bytes().len()))
    }
}

/// An application with the `sheets` and `pages` drivers and `sheets` as its
/// default driver.
fn configure(calls: &Calls) -> ApplicationBuilder {
    let calls = calls.clone();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_env("PAPERMUX_DRIVER", "sheets")
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_services(move |app| {
            app.papermux_drivers()
                .add("sheets", Sheets(calls.clone()))
                .add("pages", Pages(calls.clone()));
            app.instance(calls.clone());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/unsupported", unsupported);
                route.get("/invalid-options", invalid_options);
            });
        })
}

/// A PDF, which the default `sheets` driver does not extract.
async fn unsupported(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .bytes(b"%PDF-1.7".as_slice(), InputFormat::Pdf)
        .markdown()
        .await?)
}

async fn invalid_options(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .bytes(b"tide\n".as_slice(), InputFormat::Csv)
        .options(SheetOptions {
            delimiter: Some('"'),
        })
        .markdown()
        .await?)
}

fn create() -> Application {
    configure(&Calls::default()).create()
}

/// The application's service and the parser invocations it records.
async fn service(app: &Application) -> (Inject<PaperMux>, Calls) {
    let calls = (*app.resolve::<Calls>().await).clone();
    (app.resolve::<PaperMux>().await, calls)
}

// Discovery

#[laravel::test(app = create)]
async fn the_default_driver_reports_the_formats_it_extracts_as_markdown(app: Application) {
    let (papermux, calls) = service(&app).await;

    assert!(papermux.supports(InputFormat::Csv, Capability::Markdown));
    assert!(papermux.supports(InputFormat::Xlsx, Capability::Markdown));
    assert!(!papermux.supports(InputFormat::Pdf, Capability::Markdown));
    assert!(!papermux.supports(InputFormat::Docx, Capability::Markdown));
    assert_eq!(calls.take(), [], "discovery invokes no parser");
}

#[laravel::test(app = create)]
async fn a_named_driver_reports_its_own_formats_whatever_the_default(app: Application) {
    let (papermux, calls) = service(&app).await;

    let pdf = papermux.driver_supports("pages", InputFormat::Pdf, Capability::Markdown);
    let csv = papermux.driver_supports("pages", InputFormat::Csv, Capability::Markdown);
    let default = papermux.driver_supports("sheets", InputFormat::Csv, Capability::Markdown);

    assert!(matches!(pdf, Ok(true)), "{pdf:?}");
    assert!(matches!(csv, Ok(false)), "{csv:?}");
    assert!(matches!(default, Ok(true)), "{default:?}");
    assert!(
        papermux.supports(InputFormat::Csv, Capability::Markdown),
        "asking about another driver leaves the default unchanged"
    );
    assert_eq!(calls.take(), [], "discovery invokes no parser");
}

#[laravel::test(app = create)]
async fn discovery_for_an_unregistered_driver_is_a_typed_error(app: Application) {
    let (papermux, _) = service(&app).await;

    let result = papermux.driver_supports("ledgr", InputFormat::Csv, Capability::Markdown);

    assert!(
        matches!(result, Err(PaperMuxError::UnknownDriver)),
        "{result:?}"
    );
}

#[cfg(not(feature = "anydoc"))]
#[laravel::test(app = create)]
async fn discovery_for_a_compiled_out_built_in_driver_is_unavailable(app: Application) {
    let (papermux, _) = service(&app).await;

    let result = papermux.driver_supports("anydoc", InputFormat::Docx, Capability::Markdown);

    assert!(
        matches!(result, Err(PaperMuxError::DriverUnavailable)),
        "{result:?}"
    );
}

// Rejection before parsing

#[laravel::test(app = create)]
async fn an_unsupported_format_is_rejected_before_the_source_is_read(app: Application) {
    let (papermux, calls) = service(&app).await;

    let results = [
        // A missing file would be reported missing if it were opened.
        papermux
            .file(concat!(env!("CARGO_TARGET_TMPDIR"), "/absent.pdf"))
            .markdown()
            .await,
        // An undefined disk would be reported unavailable if looked up.
        papermux
            .disk("archive", "reports/absent.pdf")
            .markdown()
            .await,
        papermux
            .bytes(b"%PDF-1.7".as_slice(), InputFormat::Pdf)
            .markdown()
            .await,
        // The named driver is asked, not the default.
        papermux
            .bytes(b"a,b\n".as_slice(), InputFormat::Csv)
            .driver("pages")
            .markdown()
            .await,
    ];

    for result in results {
        assert!(
            matches!(result, Err(PaperMuxError::UnsupportedFormat)),
            "{result:?}"
        );
    }
    assert_eq!(
        calls.take(),
        [],
        "no parser runs, and no other driver is tried in its place"
    );
}

/// The smallest content each format's container signature accepts.
fn signed(format: InputFormat) -> &'static [u8] {
    match format {
        InputFormat::Doc | InputFormat::Xls | InputFormat::Ppt => {
            &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]
        }
        InputFormat::Rtf => b"{\\rtf1}",
        InputFormat::Pdf => b"%PDF-1.7",
        InputFormat::Csv => b"tide,height\n",
        _ => b"PK\x03\x04",
    }
}

#[laravel::test(app = create)]
async fn discovery_agrees_with_extraction_for_every_driver_and_format(app: Application) {
    let (papermux, calls) = service(&app).await;
    let mut supported = Vec::new();

    for driver in ["sheets", "pages"] {
        for &format in InputFormat::ALL {
            let advertised = papermux
                .driver_supports(driver, format, Capability::Markdown)
                .expect("the driver is registered");
            let result = papermux
                .bytes(signed(format), format)
                .driver(driver)
                .markdown()
                .await;
            let invoked: Vec<_> = calls
                .take()
                .into_iter()
                .map(|call| (call.driver, call.format))
                .collect();

            if advertised {
                supported.push((driver, format));
                assert!(result.is_ok(), "{driver} {format:?}: {result:?}");
                assert_eq!(invoked, [(driver, format)], "{driver} {format:?}");
            } else {
                assert!(
                    matches!(result, Err(PaperMuxError::UnsupportedFormat)),
                    "{driver} {format:?}: {result:?}"
                );
                assert_eq!(invoked, [], "{driver} {format:?}");
            }
        }
    }
    assert_eq!(
        supported,
        [
            ("sheets", InputFormat::Xlsx),
            ("sheets", InputFormat::Csv),
            ("pages", InputFormat::Docx),
            ("pages", InputFormat::Pdf),
        ]
    );
}

// Typed driver options

#[laravel::test(app = create)]
async fn typed_options_reach_the_selected_driver(app: Application) {
    let (papermux, calls) = service(&app).await;
    let sheet = SheetOptions {
        delimiter: Some(';'),
    };
    let page = PageOptions {
        first_page: 3,
        password: None,
    };

    papermux
        .bytes(b"tide;height\n".as_slice(), InputFormat::Csv)
        .options(sheet.clone())
        .markdown()
        .await
        .expect("the default driver extracts it");
    papermux
        .bytes(signed(InputFormat::Pdf), InputFormat::Pdf)
        .driver("pages")
        .options(page.clone())
        .markdown()
        .await
        .expect("the named driver extracts it");

    assert_eq!(
        calls.take(),
        [
            Call {
                driver: "sheets",
                format: InputFormat::Csv,
                options: format!("{sheet:?}"),
            },
            Call {
                driver: "pages",
                format: InputFormat::Pdf,
                options: format!("{page:?}"),
            },
        ]
    );
}

#[laravel::test(app = create)]
async fn options_for_another_driver_are_rejected_before_the_source_is_read(app: Application) {
    let (papermux, calls) = service(&app).await;

    let results = [
        // `sheets` is the default; a missing file would be reported missing.
        papermux
            .file(concat!(env!("CARGO_TARGET_TMPDIR"), "/absent.csv"))
            .options(PageOptions::default())
            .markdown()
            .await,
        // An undefined disk would be reported unavailable if looked up.
        papermux
            .disk("archive", "reports/absent.pdf")
            .driver("pages")
            .options(SheetOptions::default())
            .markdown()
            .await,
        // Options of no driver's type at all.
        papermux
            .bytes(b"tide\n".as_slice(), InputFormat::Csv)
            .options("delimiter=;")
            .markdown()
            .await,
    ];

    for result in results {
        assert!(
            matches!(
                result,
                Err(PaperMuxError::InvalidOptions {
                    problem: OptionsProblem::Mismatched
                })
            ),
            "{result:?}"
        );
    }
    assert_eq!(calls.take(), [], "no parser runs");
}

#[laravel::test(app = create)]
async fn invalid_option_values_are_rejected_before_the_source_is_read(app: Application) {
    let (papermux, calls) = service(&app).await;
    let absent = |name: &str| format!("{}/{name}", env!("CARGO_TARGET_TMPDIR"));
    let invalid = |option| PaperMuxError::InvalidOptions {
        problem: OptionsProblem::InvalidValue { option },
    };

    let quote = papermux
        .file(absent("absent.csv"))
        .options(SheetOptions {
            delimiter: Some('"'),
        })
        .markdown()
        .await;
    // Valid for CSV, but a workbook has no delimiter to apply it to.
    let not_applicable = papermux
        .file(absent("absent.xlsx"))
        .options(SheetOptions {
            delimiter: Some(';'),
        })
        .markdown()
        .await;
    let page_zero = papermux
        .disk("archive", "reports/absent.pdf")
        .driver("pages")
        .options(PageOptions {
            first_page: 0,
            password: Some("hunter2-secret".into()),
        })
        .markdown()
        .await;

    for (result, option) in [
        (quote, "delimiter"),
        (not_applicable, "delimiter"),
        (page_zero, "first_page"),
    ] {
        let error = result.expect_err("the options are invalid");
        assert_eq!(format!("{error:?}"), format!("{:?}", invalid(option)));
    }
    assert_eq!(calls.take(), [], "no parser runs");
}

#[laravel::test(app = create)]
async fn option_errors_name_the_option_but_never_its_value(app: Application) {
    let (papermux, _) = service(&app).await;
    let secret = "sk_live_hunter2";
    let extraction = papermux
        .bytes(b"%PDF-1.7".as_slice(), InputFormat::Pdf)
        .driver("pages")
        .options(PageOptions {
            first_page: 0,
            password: Some(secret.into()),
        });

    let shown = format!("{extraction:?}");
    let error = extraction.markdown().await.expect_err("page 0 is invalid");

    assert_eq!(
        error.to_string(),
        "The extraction options are invalid: the `first_page` option has an invalid value."
    );
    for diagnostic in [shown, format!("{error:?}"), error.to_string()] {
        assert!(!diagnostic.contains(secret), "{diagnostic}");
    }
}

#[laravel::test(app = create)]
async fn without_options_the_driver_receives_its_default_options(app: Application) {
    let (papermux, calls) = service(&app).await;

    let markdown = papermux
        .bytes(b"tide\n".as_slice(), InputFormat::Csv)
        .markdown()
        .await
        .expect("extracts");
    papermux
        .bytes(signed(InputFormat::Docx), InputFormat::Docx)
        .driver("pages")
        .markdown()
        .await
        .expect("extracts");

    assert_eq!(markdown, "sheets:tide\n", "the output is unchanged");
    assert_eq!(
        calls.take(),
        [
            Call {
                driver: "sheets",
                format: InputFormat::Csv,
                options: format!("{:?}", SheetOptions::default()),
            },
            Call {
                driver: "pages",
                format: InputFormat::Docx,
                options: format!("{:?}", PageOptions::default()),
            },
        ]
    );
}

#[laravel::test(app = create)]
async fn options_stay_with_their_extraction_whichever_driver_is_selected_last(app: Application) {
    let (papermux, calls) = service(&app).await;
    let configured = papermux
        .bytes(b"tide\n".as_slice(), InputFormat::Csv)
        .options(SheetOptions {
            delimiter: Some('\t'),
        });

    // Selecting another driver afterwards does not discard the options.
    let switched = configured
        .clone()
        .driver("pages")
        .format(InputFormat::Pdf)
        .markdown()
        .await;
    configured.markdown().await.expect("extracts");
    papermux
        .bytes(b"tide\n".as_slice(), InputFormat::Csv)
        .markdown()
        .await
        .expect("extracts");

    assert!(
        matches!(
            switched,
            Err(PaperMuxError::InvalidOptions {
                problem: OptionsProblem::Mismatched
            })
        ),
        "{switched:?}"
    );
    let options: Vec<_> = calls.take().into_iter().map(|call| call.options).collect();
    assert_eq!(
        options,
        [
            format!(
                "{:?}",
                SheetOptions {
                    delimiter: Some('\t')
                }
            ),
            format!("{:?}", SheetOptions::default()),
        ],
        "a later extraction does not inherit another's options"
    );
}

#[laravel::test(app = create)]
async fn common_settings_still_apply_alongside_driver_options(app: Application) {
    let (papermux, calls) = service(&app).await;
    let options = SheetOptions {
        delimiter: Some(';'),
    };

    let too_large = papermux
        .bytes(b"tide;height\n".as_slice(), InputFormat::Csv)
        .options(options.clone())
        .max_input_bytes(4)
        .markdown()
        .await;
    let mismatch = papermux
        .bytes(b"%PDF-1.7".as_slice(), InputFormat::Csv)
        .options(options.clone())
        .markdown()
        .await;
    let hinted = papermux
        .file(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/berth-manifest.csv"
        ))
        .options(options.clone())
        .format(InputFormat::Csv)
        .max_input_bytes(64 * 1024)
        .markdown()
        .await;

    assert!(
        matches!(too_large, Err(PaperMuxError::InputTooLarge { limit: 4 })),
        "{too_large:?}"
    );
    assert!(
        matches!(mismatch, Err(PaperMuxError::InvalidInput { .. })),
        "{mismatch:?}"
    );
    assert!(hinted.is_ok(), "{hinted:?}");
    assert_eq!(
        calls.take(),
        [Call {
            driver: "sheets",
            format: InputFormat::Csv,
            options: format!("{options:?}"),
        }],
        "only the valid, bounded extraction reaches the parser"
    );
}

/// `tagging` options: a label the driver echoes.
#[derive(Debug, Default)]
struct Tag(&'static str);

/// Waits until `parties` extractions are inside the driver at once, so
/// finishing proves they overlapped, then echoes the options it was given.
struct Tagging {
    arrived: watch::Sender<usize>,
    parties: usize,
}

impl Driver for Tagging {
    type Options = Tag;

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    async fn markdown(&self, input: Input, tag: &Tag) -> Result<String, PaperMuxError> {
        self.arrived.send_modify(|arrived| *arrived += 1);
        self.arrived
            .subscribe()
            .wait_for(|arrived| *arrived >= self.parties)
            .await
            .expect("the sender outlives the driver");
        Ok(format!(
            "{}:{}",
            tag.0,
            String::from_utf8_lossy(input.bytes())
        ))
    }
}

#[laravel::test]
async fn overlapping_extractions_keep_their_own_options() {
    let arrived = watch::Sender::new(0);
    let app = {
        let arrived = arrived.clone();
        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_envs(PAPERMUX_DEFAULTS)
            .with_env("PAPERMUX_DRIVER", "tagging")
            // A custom driver has one extraction slot unless configured, and
            // the rendezvous needs all three inside it at once.
            .with_config(|config, _| {
                config
                    .section_mut::<PaperMuxConfig>()
                    .driver_slots
                    .insert("tagging".to_owned(), 3);
            })
            .with_providers(|providers| {
                providers.add(PaperMuxServiceProvider);
            })
            .with_services(move |app| {
                app.papermux_drivers().add(
                    "tagging",
                    Tagging {
                        arrived: arrived.clone(),
                        parties: 3,
                    },
                );
            })
            .create()
    };
    let papermux = app.resolve::<PaperMux>().await;
    let extract = |text: &'static str, tag: Option<&'static str>| {
        let extraction = papermux.bytes(text.as_bytes(), InputFormat::Csv);
        match tag {
            Some(tag) => extraction.options(Tag(tag)),
            None => extraction,
        }
        .markdown()
    };

    // The rendezvous makes the overlap certain; the timeout only turns a
    // regression into a failure instead of a hang.
    let (north, untagged, south) = laravel::task::timeout(Duration::from_secs(30), async {
        tokio::join!(
            extract("a", Some("north")),
            extract("b", None),
            extract("c", Some("south")),
        )
    })
    .await
    .expect("all three extractions were inside the driver at once");
    let later = extract("d", None).await;

    assert_eq!(north.expect("extracts"), "north:a");
    assert_eq!(untagged.expect("extracts"), ":b");
    assert_eq!(south.expect("extracts"), "south:c");
    assert_eq!(later.expect("extracts"), ":d");
}

// The built-in driver

#[cfg(feature = "anydoc")]
#[laravel::test(app = create)]
async fn anydoc_takes_no_options_and_rejects_any_before_the_source_is_read(app: Application) {
    let (papermux, calls) = service(&app).await;

    let error = papermux
        .file(concat!(env!("CARGO_TARGET_TMPDIR"), "/absent.docx"))
        .driver("anydoc")
        .options(PageOptions::default())
        .markdown()
        .await
        .expect_err("AnyDoc takes no options");

    assert!(
        matches!(
            error,
            PaperMuxError::InvalidOptions {
                problem: OptionsProblem::Mismatched
            }
        ),
        "{error:?}"
    );
    assert_eq!(calls.take(), [], "no driver runs in its place");
}

// Laravel integration

#[laravel::test(app = create)]
async fn rejections_reach_handlers_with_http_statuses(app: Application) {
    let calls = app.resolve::<Calls>().await;

    app.get("/unsupported").await.assert_status(415);
    app.get("/invalid-options").await.assert_status(422);
    assert_eq!(calls.take(), [], "no parser runs");
}
