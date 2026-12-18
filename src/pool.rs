//! Per-driver extraction capacity: a bounded number of extraction slots and a
//! bounded, first-come first-served line of requests waiting for one.
//!
//! Capacity is held by ownership. A request admitted to a pool holds a
//! [`Ticket`]; once a slot is free the ticket becomes a [`Slot`], which the
//! extraction's work owns until it ends. Dropping either, whether the work
//! finished, failed, unwound or a waiting caller gave up, returns its
//! capacity. Nothing is counted or released by hand.

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::PaperMuxError;

/// One driver's extraction capacity, shared by every clone of the service.
#[derive(Clone)]
pub(crate) struct Pool {
    /// Room in the pool: one permit per slot plus one per waiting place.
    /// Taken without waiting, so a full pool rejects at once.
    admission: Arc<Semaphore>,
    /// The extraction slots, granted to admitted requests in arrival order.
    slots: Arc<Semaphore>,
}

impl Pool {
    pub(crate) fn new(slots: u32, waiting: u32) -> Self {
        let slots = to_permits(slots);
        Self {
            admission: Arc::new(Semaphore::new(slots.saturating_add(to_permits(waiting)))),
            slots: Arc::new(Semaphore::new(slots)),
        }
    }

    /// Admits a request, or rejects it with
    /// [`Overloaded`](PaperMuxError::Overloaded) when every slot is taken and
    /// the line is full. Never waits.
    pub(crate) fn admit(&self) -> Result<Ticket, PaperMuxError> {
        let admission = Arc::clone(&self.admission)
            .try_acquire_owned()
            .map_err(|_| PaperMuxError::Overloaded)?;
        Ok(Ticket {
            admission,
            slots: Arc::clone(&self.slots),
        })
    }
}

/// A request's place in a pool, before it has a slot.
pub(crate) struct Ticket {
    admission: OwnedSemaphorePermit,
    slots: Arc<Semaphore>,
}

impl Ticket {
    /// Waits for a slot, behind every request admitted earlier.
    ///
    /// Dropping the future leaves the line at once: the place is free for
    /// another request and the abandoned request can never take a slot.
    pub(crate) async fn slot(self) -> Slot {
        let slot = self
            .slots
            .acquire_owned()
            .await
            .expect("a pool's semaphores are never closed");
        Slot {
            _slot: slot,
            _admission: self.admission,
        }
    }
}

/// An extraction slot. Whoever owns it, the extraction's work, holds the
/// capacity; dropping it releases the slot and the place in the pool.
pub(crate) struct Slot {
    _slot: OwnedSemaphorePermit,
    _admission: OwnedSemaphorePermit,
}

/// Converts a configured count to semaphore permits, capped so a slot count
/// and a waiting count together stay within a semaphore's limit.
fn to_permits(count: u32) -> usize {
    usize::try_from(count)
        .unwrap_or(usize::MAX)
        .min(Semaphore::MAX_PERMITS / 2)
}

/// Every driver's pool in one application, built once at boot.
pub(crate) struct Pools(BTreeMap<String, Pool>);

impl Pools {
    /// One pool per registered driver, each allowing `waiting` waiters.
    pub(crate) fn new<'a>(drivers: impl IntoIterator<Item = (&'a str, u32)>, waiting: u32) -> Self {
        Self(
            drivers
                .into_iter()
                .map(|(name, slots)| (name.to_owned(), Pool::new(slots, waiting)))
                .collect(),
        )
    }

    /// The pool of a registered driver.
    pub(crate) fn get(&self, driver: &str) -> &Pool {
        self.0
            .get(driver)
            .expect("every registered driver has a pool")
    }
}
