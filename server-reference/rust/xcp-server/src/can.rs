//! XCP on CAN with an `embedded-can` driver: one packet per classic CAN
//! frame, without a transport header, so `CTO` and `DTO` are 8.

use embedded_can::{Frame, Id, blocking::Can};

use crate::{Transmit, Xcp};

/// Sends the server's packets as CAN frames with one identifier
/// (`xcp_can_init()` of the C server).
pub struct CanTransmit<C> {
    can: C,
    id: Id,
    failed: bool,
}

impl<C: Can> CanTransmit<C> {
    /// Packets go out on `can` with identifier `id` (slave to master).
    pub fn new(can: C, id: impl Into<Id>) -> Self {
        Self {
            can,
            id: id.into(),
            failed: false,
        }
    }

    /// The driver, to receive with.
    pub fn can(&mut self) -> &mut C {
        &mut self.can
    }

    /// Whether a packet could not be sent since the last call. A server
    /// whose master is gone should then [`disconnect`](Xcp::disconnect).
    pub fn take_failed(&mut self) -> bool {
        core::mem::take(&mut self.failed)
    }

    /// Releases the driver.
    pub fn free(self) -> C {
        self.can
    }
}

impl<C: Can> Transmit for CanTransmit<C> {
    fn send(&mut self, packet: &[u8]) {
        let sent = match C::Frame::new(self.id, &packet[..packet.len().min(8)]) {
            Some(frame) => self.can.transmit(&frame).is_ok(),
            None => false,
        };
        self.failed |= !sent;
    }
}

/// Gives the server a frame received on the command identifier (master to
/// slave); the response goes to `tx` (`xcp_can_rx()` of the C server).
pub fn receive<F: Frame>(server: &mut dyn Xcp, frame: &F, tx: &mut dyn Transmit) {
    if !frame.is_remote_frame() && !frame.data().is_empty() {
        server.command(frame.data(), tx);
    }
}
