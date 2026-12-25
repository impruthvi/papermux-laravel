use std::collections::BTreeMap;

use laravel::config::Section;

use crate::PaperMux;
use crate::driver::{DEFAULT_DRIVER, built_in};

/// PaperMux's configuration section, read from the environment.
///
/// [`PaperMuxServiceProvider`](crate::PaperMuxServiceProvider) discovers it,
/// so there is nothing to register. Override a field in the application's
/// `with_config` callback, which runs after the provider:
///
/// ```no_run
/// use laravel::Application;
/// use papermux_laravel::PaperMuxConfig;
///
/// Application::configure().with_config(|config, _| {
///     config.section_mut::<PaperMuxConfig>().driver = "scanner".into();
/// });
/// ```
///
/// The completed configuration is checked when the application boots, after
/// every driver is registered. An unknown or unavailable default driver, a
/// zero input size limit, an invalid timeout, zero slots, or slots for a name that is
/// not a registered custom driver stop the application from starting with
/// [`PaperMuxError::InvalidConfiguration`](crate::PaperMuxError::InvalidConfiguration).
/// PaperMux never substitutes another driver.
#[derive(Debug, Clone, Section)]
#[non_exhaustive]
pub struct PaperMuxConfig {
    /// The default driver: the registered driver for extractions that do
    /// not name one (`PAPERMUX_DRIVER`, `anydoc` by default).
    #[env("PAPERMUX_DRIVER", default = DEFAULT_DRIVER.name.to_owned())]
    pub driver: String,

    /// The application's input size limit, in source bytes
    /// (`PAPERMUX_MAX_INPUT_BYTES`, 25 MiB by default). An extraction may
    /// lower it but never raise it. It must be at least 1.
    #[env("PAPERMUX_MAX_INPUT_BYTES", default = PaperMux::DEFAULT_INPUT_SIZE_LIMIT)]
    pub max_input_bytes: u64,

    /// Total seconds per extraction (`PAPERMUX_TIMEOUT_SECONDS`, 60 by default).
    #[env(with = timeout_seconds, default = PaperMux::DEFAULT_TIMEOUT_SECONDS)]
    pub timeout_seconds: u64,

    /// Extraction slots for the built-in `anydoc` driver: how many AnyDoc
    /// extractions run at once in this process (`PAPERMUX_ANYDOC_SLOTS`, 2
    /// by default). It must be at least 1.
    #[env("PAPERMUX_ANYDOC_SLOTS", default = PaperMux::DEFAULT_ANYDOC_SLOTS)]
    pub anydoc_slots: u32,

    /// Extraction slots for registered custom drivers, by driver name. A
    /// driver not listed has
    /// [`PaperMux::DEFAULT_DRIVER_SLOTS`](crate::PaperMux::DEFAULT_DRIVER_SLOTS)
    /// (one). Each count must be at least 1, and each name a registered
    /// custom driver; configure `anydoc` with
    /// [`anydoc_slots`](Self::anydoc_slots) instead.
    pub driver_slots: BTreeMap<String, u32>,

    /// How many requests may wait for each driver's extraction slots
    /// (`PAPERMUX_MAX_WAITING`, 16 by default). Beyond this a request fails
    /// at once with
    /// [`PaperMuxError::Overloaded`](crate::PaperMuxError::Overloaded). Zero
    /// rejects every request that finds the slots busy. LiteParse has one
    /// line per process, so requests from other applications in the process
    /// count towards the limit; see [Capacity](crate#capacity).
    #[env("PAPERMUX_MAX_WAITING", default = PaperMux::DEFAULT_MAX_WAITING)]
    pub max_waiting: u32,
}

impl PaperMuxConfig {
    /// The extraction slots configured for a registered driver, or its
    /// default.
    pub(crate) fn slots(&self, driver: &str) -> u32 {
        if let Some(policy) = built_in(driver) {
            return (policy.slots)(self);
        }
        self.driver_slots
            .get(driver)
            .copied()
            .unwrap_or(PaperMux::DEFAULT_DRIVER_SLOTS)
    }
}

// Laravel includes malformed numeric values in its diagnostics. Read text
// and let boot validation reject malformed values with a fixed message.
fn timeout_seconds(env: &laravel::config::Env) -> Option<u64> {
    env.get::<String>("PAPERMUX_TIMEOUT_SECONDS")
        .map(|value| value.parse().unwrap_or(0))
}
