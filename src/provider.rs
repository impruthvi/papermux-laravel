use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::{Drivers, PaperMux, PaperMuxConfig, RegistersDrivers};

/// Registers [`PaperMuxConfig`], the application's [`Drivers`] and the
/// injectable [`PaperMux`] service, and checks them at boot.
pub struct PaperMuxServiceProvider;

impl ServiceProvider for PaperMuxServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        // Creates the registry, so it is bound even if nothing else
        // registers a driver.
        app.papermux_drivers();
        app.singleton(async |app| {
            let config = app.config().section::<PaperMuxConfig>().clone();
            let drivers = app.resolve::<Drivers>().await?;
            Ok(PaperMux::configure(&config, drivers)?)
        });
    }

    /// Builds the service, so every registration and the completed
    /// configuration are checked before the application serves anything.
    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let service = app.resolve::<PaperMux>().await?;
        service.check_default_readiness().await?;
        Ok(())
    }
}
