//! XCP server (slave) for `no_std` targets: calibration and dynamic DAQ.
//!
//! The Rust counterpart of the C server in `server-reference/c/`, with the same commands
//! and answers (`server-reference/c/CONTRACT.md`). Annotate the variables, create a
//! [`Server`], give it the command packets that arrive and call
//! [`Server::event`] at each measurement raster:
//!
//! ```ignore
//! use xcp_server::{calibration, measurement, Config, Event, Server, Unit, Unrestricted};
//!
//! static EV_10MS: Event = Event::new(c"10ms", 10, Unit::Ms1);
//!
//! #[measurement(event = EV_10MS)]
//! static counter: u32 = 0;          // a value to watch
//! #[calibration]
//! static gain: f32 = 1.0;           // a value to tune
//!
//! // Classic CAN: 8 byte packets, 2 DAQ lists, 16 ODTs, 64 entries.
//! let mut xcp: Server<_, _, 8, 8, 2, 16, 64> =
//!     Server::new(Config::new("ecu").events(&[&EV_10MS]), Unrestricted, clock);
//!
//! loop {
//!     if let Some(frame) = can.receive() {
//!         xcp.command(frame.data(), &mut tx);
//!     }
//!     if tick_10ms() {
//!         counter.set(counter.get() + 1);
//!         xcp.event(0, &mut tx);
//!     }
//! }
//! ```
//!
//! What depends on the target is a trait: [`Memory`] (which addresses the
//! master may read and write), [`Clock`] (the DAQ timestamp) and [`Transmit`]
//! (sending a packet). The transports are behind cargo features:
//!
//! | Feature | Transport |
//! | --- | --- |
//! | `embedded-can` | [`can`]: one packet per CAN frame, any `embedded-can` driver |
//! | `embedded-io` | [`sxi`]: serial byte stream with `LEN`/`CTR` framing |
//! | `std` | [`net`]: TCP and UDP on one port; [`socketcan`]: Linux SocketCAN; [`task`]: command and event threads |
//!
//! [`frame`] has the `LEN`/`CTR` framing itself, for a transport of your own.

#![cfg_attr(not(feature = "std"), no_std)]

mod core;
pub mod frame;
mod memory;
mod var;

#[cfg(feature = "embedded-can")]
pub mod can;
#[cfg(feature = "std")]
pub mod net;
#[cfg(feature = "critical-section")]
mod shared;
#[cfg(all(feature = "std", target_os = "linux"))]
pub mod socketcan;
#[cfg(feature = "embedded-io")]
pub mod sxi;
#[cfg(feature = "std")]
pub mod task;

pub use crate::core::{Config, Event, Server};
pub use crate::memory::{Address, Memory, Region, Regions, Unrestricted};
#[cfg(feature = "critical-section")]
pub use crate::shared::Shared;
pub use crate::var::{Kind, Scalar, Symbol, Var, symbols};
#[cfg(feature = "macros")]
pub use xcp_server_macros::{calibration, measurement};
pub use xcp_wire::{self as wire, ErrorCode, Unit};

/// Sends the server's packets to the master.
pub trait Transmit {
    /// Sends one response or DAQ packet, without a transport header. The
    /// server does not learn whether it was sent.
    fn send(&mut self, packet: &[u8]);
}

impl<T: Transmit + ?Sized> Transmit for &mut T {
    fn send(&mut self, packet: &[u8]) {
        (**self).send(packet);
    }
}

/// The clock of the DAQ timestamp (`xcp_port_timestamp()`).
pub trait Clock {
    /// Whether DAQ packets can carry a timestamp (`XCP_ENABLE_TIMESTAMP`).
    const ENABLED: bool = true;
    /// The unit of the timestamp (`XCP_TIMESTAMP_UNIT`).
    const UNIT: Unit = Unit::Us1;
    /// Timestamp ticks per unit (`XCP_TIMESTAMP_TICKS`).
    const TICKS: u16 = 1;

    /// The time now, in `TICKS` of `UNIT`. Wraps around.
    fn timestamp(&mut self) -> u32;
}

/// No clock: DAQ lists cannot have a timestamp.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoClock;

impl Clock for NoClock {
    const ENABLED: bool = false;

    fn timestamp(&mut self) -> u32 {
        0
    }
}

/// A [`Clock`] from a function: `FnClock(|| micros())`, in microseconds.
#[derive(Clone, Copy, Debug)]
pub struct FnClock<F>(pub F);

impl<F: FnMut() -> u32> Clock for FnClock<F> {
    fn timestamp(&mut self) -> u32 {
        (self.0)()
    }
}

/// A [`Server`] of any size, for code that should not name its seven
/// parameters: the transports take `&mut dyn Xcp`.
pub trait Xcp {
    /// [`Server::command`].
    fn command(&mut self, packet: &[u8], tx: &mut dyn Transmit);
    /// [`Server::event`].
    fn event(&mut self, event: u16, tx: &mut dyn Transmit);
    /// [`Server::disconnect`].
    fn disconnect(&mut self);
    /// [`Server::is_connected`].
    fn is_connected(&self) -> bool;
    /// The largest command packet (`CTO`).
    fn max_cto(&self) -> usize;
}
