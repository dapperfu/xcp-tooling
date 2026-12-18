//! A server, or a server with its transport, that the main loop and
//! interrupt handlers both use (`XCP_ENABLE_LOCK` of the C server).

use core::cell::RefCell;

use critical_section::Mutex;

/// A value behind a critical section.
///
/// ```ignore
/// static XCP: Shared<Option<(MyServer, MyTx)>> = Shared::new(None);
///
/// // main loop
/// XCP.with(|x| if let Some((server, tx)) = x { server.command(&packet, tx) });
/// // timer interrupt
/// XCP.with(|x| if let Some((server, tx)) = x { server.event(0, tx) });
/// ```
pub struct Shared<T>(Mutex<RefCell<T>>);

impl<T> Shared<T> {
    /// Wraps a value.
    pub const fn new(value: T) -> Self {
        Self(Mutex::new(RefCell::new(value)))
    }

    /// Runs `f` on the value with interrupts held off.
    ///
    /// # Panics
    ///
    /// If called from inside another `with` of the same value.
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        critical_section::with(|cs| f(&mut self.0.borrow_ref_mut(cs)))
    }
}
