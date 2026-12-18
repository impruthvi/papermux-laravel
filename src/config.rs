use laravel::config::Section;

use crate::PaperMux;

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
/// every driver is registered. An unknown or unavailable default driver or a
/// zero limit stops the application from starting with
/// [`PaperMuxError::InvalidConfiguration`](crate::PaperMuxError::InvalidConfiguration).
/// PaperMux never substitutes another driver.
#[derive(Debug, Clone, Section)]
#[non_exhaustive]
pub struct PaperMuxConfig {
    /// The default driver: the registered driver for extractions that do
    /// not name one (`PAPERMUX_DRIVER`, `anydoc` by default).
    #[env("PAPERMUX_DRIVER", default = "anydoc")]
    pub driver: String,

    /// The application's input size limit, in source bytes
    /// (`PAPERMUX_MAX_INPUT_BYTES`, 25 MiB by default). An extraction may
    /// lower it but never raise it. It must be at least 1.
    #[env("PAPERMUX_MAX_INPUT_BYTES", default = PaperMux::DEFAULT_INPUT_SIZE_LIMIT)]
    pub max_input_bytes: u64,
}
