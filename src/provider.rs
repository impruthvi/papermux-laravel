use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

use crate::PaperMux;

/// Registers the injectable [`PaperMux`] service.
pub struct PaperMuxServiceProvider;

impl ServiceProvider for PaperMuxServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.singleton(async |_| Ok(PaperMux::new()));
    }
}
