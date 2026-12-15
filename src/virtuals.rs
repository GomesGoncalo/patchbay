//! The virtual devices on this computer, shared by every wire that uses them.
//!
//! A device is made when the first wire needs it and removed when the last one
//! goes, so it never outlives the wires that use it.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::devices::Virtual;

type Maker<D> = dyn Fn(Virtual) -> Result<D, String> + Send + Sync;

struct Slot<D> {
    users: usize,
    /// Dropping it removes the device.
    device: Option<D>,
}

struct Inner<D> {
    make: Box<Maker<D>>,
    slots: Mutex<HashMap<Virtual, Slot<D>>>,
}

impl<D> Inner<D> {
    fn slots(&self) -> MutexGuard<'_, HashMap<Virtual, Slot<D>>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Makes and removes the devices. Clones share them.
pub struct Shared<D>(Arc<Inner<D>>);

impl<D> Clone for Shared<D> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<D> fmt::Debug for Shared<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Shared")
    }
}

impl<D> Shared<D> {
    pub fn new(make: impl Fn(Virtual) -> Result<D, String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(Inner {
            make: Box::new(make),
            slots: Mutex::new(HashMap::new()),
        }))
    }

    /// Makes the device if no wire is using it yet, and keeps it until the
    /// returned lease is dropped.
    pub fn lease(&self, which: Virtual) -> Result<Lease<D>, String> {
        let mut slots = self.0.slots();
        let slot = slots.entry(which).or_insert(Slot {
            users: 0,
            device: None,
        });
        if slot.device.is_none() {
            slot.device = Some((self.0.make)(which)?);
        }
        slot.users += 1;
        Ok(Lease {
            shared: Arc::clone(&self.0),
            which,
        })
    }
}

/// One wire's use of a virtual device.
pub struct Lease<D> {
    shared: Arc<Inner<D>>,
    which: Virtual,
}

impl<D> Drop for Lease<D> {
    fn drop(&mut self) {
        let removed = {
            let mut slots = self.shared.slots();
            let last = slots.get_mut(&self.which).is_some_and(|slot| {
                slot.users -= 1;
                slot.users == 0
            });
            if last {
                slots.remove(&self.which).and_then(|slot| slot.device)
            } else {
                None
            }
        };
        // Outside the lock, since removing it may be slow.
        drop(removed);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::devices::VirtualKind;

    /// Counts what is made and what is still around.
    struct Device(Arc<AtomicUsize>);

    impl Drop for Device {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    const SPEAKER: Virtual = Virtual {
        id: 1,
        kind: VirtualKind::Speaker,
    };
    const OTHER: Virtual = Virtual {
        id: 2,
        kind: VirtualKind::Speaker,
    };

    fn counted() -> (Shared<Device>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let (made, alive) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (m, a) = (made.clone(), alive.clone());
        let shared = Shared::new(move |_| {
            m.fetch_add(1, Ordering::SeqCst);
            a.fetch_add(1, Ordering::SeqCst);
            Ok(Device(a.clone()))
        });
        (shared, made, alive)
    }

    #[test]
    fn wires_share_one_device_which_goes_with_the_last_of_them() {
        let (shared, made, alive) = counted();
        let first = shared.lease(SPEAKER).unwrap();
        let second = shared.lease(SPEAKER).unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 1);
        drop(first);
        assert_eq!(alive.load(Ordering::SeqCst), 1);
        drop(second);
        assert_eq!(alive.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn it_is_made_again_when_wired_again() {
        let (shared, made, alive) = counted();
        drop(shared.lease(SPEAKER).unwrap());
        let _again = shared.lease(SPEAKER).unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 2);
        assert_eq!(alive.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn each_device_is_separate() {
        let (shared, made, _) = counted();
        let _first = shared.lease(SPEAKER).unwrap();
        let _other = shared.lease(OTHER).unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_device_that_cannot_be_made_is_an_error_and_leaves_nothing_leased() {
        let fail = Shared::<Device>::new(|_| Err("no server".into()));
        assert_eq!(fail.lease(SPEAKER).err().as_deref(), Some("no server"));
    }
}
