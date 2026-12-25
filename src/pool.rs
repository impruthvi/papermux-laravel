//! Per-driver extraction capacity: a bounded number of extraction slots and a
//! bounded, first-come first-served line of requests waiting for one.
//!
//! Capacity is held by ownership. A request admitted to a pool holds a
//! [`Ticket`]; once a slot is free the ticket becomes a [`Slot`], which the
//! extraction's work owns until it ends. Dropping either, whether the work
//! finished, failed, unwound or a waiting caller gave up, returns its
//! capacity, so nothing is released by hand.
//!
//! A pool belongs to one application, except a built-in driver's shared pool,
//! which every application in the process uses. The waiting limit is always
//! the application's own, so it is an argument of admission rather than a
//! property of the pool: a request is admitted if the line, whoever is in
//! it, is shorter than its own application allows. No application's limit
//! changes another's, and which one was built first does not matter.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::PaperMuxError;
use crate::driver::built_in;

/// One driver's extraction capacity. Clones share it.
#[derive(Clone)]
pub(crate) struct Pool {
    /// The number of extraction slots.
    size: usize,
    /// Admitted requests, running or waiting.
    admitted: Arc<AtomicUsize>,
    /// The extraction slots, granted to admitted requests in arrival order.
    slots: Arc<Semaphore>,
}

impl Pool {
    pub(crate) fn new(slots: u32) -> Self {
        let size = usize::try_from(slots)
            .unwrap_or(usize::MAX)
            .min(Semaphore::MAX_PERMITS);
        Self {
            size,
            admitted: Arc::new(AtomicUsize::new(0)),
            slots: Arc::new(Semaphore::new(size)),
        }
    }

    /// Admits a request, or rejects it with
    /// [`Overloaded`](PaperMuxError::Overloaded) when every slot is taken and
    /// `waiting` requests or more are in line. Never waits.
    fn admit(&self, waiting: u32) -> Result<Ticket, PaperMuxError> {
        let room = self
            .size
            .saturating_add(usize::try_from(waiting).unwrap_or(usize::MAX));
        // Relaxed is enough: the count guards no other data, and the slots
        // themselves are the semaphore's.
        self.admitted
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |admitted| {
                (admitted < room).then_some(admitted + 1)
            })
            .map_err(|_| PaperMuxError::Overloaded)?;
        Ok(Ticket {
            place: Place(Arc::clone(&self.admitted)),
            slots: Arc::clone(&self.slots),
        })
    }
}

/// One admitted request's place in a pool; dropping it makes room.
struct Place(Arc<AtomicUsize>);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A request's place in a pool, before it has a slot.
pub(crate) struct Ticket {
    place: Place,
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
            _place: self.place,
        }
    }
}

/// An extraction slot. Whoever owns it, the extraction's work, holds the
/// capacity; dropping it releases the slot and the place in the pool.
pub(crate) struct Slot {
    _slot: OwnedSemaphorePermit,
    _place: Place,
}

/// Every driver's pool as one application uses them, built once at boot.
pub(crate) struct Pools {
    by_driver: BTreeMap<String, Pool>,
    /// How many requests the application lets wait for each driver.
    waiting: u32,
}

impl Pools {
    /// One pool per registered driver: the process's for a built-in driver
    /// that shares one, otherwise the application's own.
    pub(crate) fn new<'a>(drivers: impl IntoIterator<Item = (&'a str, u32)>, waiting: u32) -> Self {
        let pool = |name, slots| match built_in(name).and_then(|policy| policy.shared_pool) {
            Some(shared) => shared(),
            None => Pool::new(slots),
        };
        Self {
            by_driver: drivers
                .into_iter()
                .map(|(name, slots)| (name.to_owned(), pool(name, slots)))
                .collect(),
            waiting,
        }
    }

    /// Admits a request to a registered driver's pool, within the
    /// application's waiting limit; see [`Pool::admit`].
    pub(crate) fn admit(&self, driver: &str) -> Result<Ticket, PaperMuxError> {
        self.by_driver
            .get(driver)
            .expect("every registered driver has a pool")
            .admit(self.waiting)
    }
}
