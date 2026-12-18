//! Driver options carried by one extraction.

use std::any::Any;
use std::sync::Arc;

/// Options a caller gave one extraction, kept with their concrete type so
/// the selected driver can claim them.
///
/// They belong to the extraction alone, never to the shared service, and a
/// clone of the extraction shares them read-only.
#[derive(Clone)]
pub(crate) struct ExtractionOptions {
    value: Arc<dyn Any + Send + Sync>,
    type_name: &'static str,
}

impl ExtractionOptions {
    pub(crate) fn new<O: Send + Sync + 'static>(options: O) -> Self {
        Self {
            value: Arc::new(options),
            type_name: std::any::type_name::<O>(),
        }
    }

    /// The options as `O`, or `None` if they are another type.
    pub(crate) fn get<O: 'static>(&self) -> Option<&O> {
        self.value.downcast_ref()
    }

    /// The options' type name for diagnostics, which never show their
    /// values.
    pub(crate) fn type_name(&self) -> &'static str {
        self.type_name
    }
}
