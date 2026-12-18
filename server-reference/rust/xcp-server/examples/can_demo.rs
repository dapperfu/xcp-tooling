//! XCP demo ECU on Linux SocketCAN, the Rust counterpart of
//! `server-reference/c/examples/posix_demo/can_demo.c`.
//!
//! ```text
//! sudo ip link add dev vcan0 type vcan && sudo ip link set up vcan0
//! cargo run --release --example can_demo --features std -- vcan0
//! ```
//!
//! The master uses command identifier 0x7E0 and response identifier 0x7E1.

use std::time::{Duration, Instant};

use xcp_server::net::MonotonicClock;
use xcp_server::socketcan::SocketCan;
use xcp_server::{Config, Event, Server, Unit, Unrestricted, calibration, measurement};

static EV_10MS: Event = Event::new(c"10ms", 10, Unit::Ms1);
static EVENTS: [&Event; 1] = [&EV_10MS];

#[measurement(event = EV_10MS)]
static demo_counter: u32 = 0;
#[calibration]
static demo_enable: u8 = 1;

/// Classic CAN packets, and the C server's default DAQ pool.
type CanServer = Server<Unrestricted, MonotonicClock, 8, 8, 8, 32, 256>;

fn main() -> std::io::Result<()> {
    if std::env::args().skip(1).any(|a| a == "-h" || a == "--help") {
        println!(
            "Usage: can_demo [ifname]

Arguments:
  ifname       SocketCAN interface (default: vcan0)

Options:
  -h, --help   show this help"
        );
        return Ok(());
    }
    let ifname = std::env::args().nth(1).unwrap_or_else(|| "vcan0".into());
    // SAFETY: a demo; the master is trusted to use the addresses of the
    // annotated variables.
    let memory = unsafe { Unrestricted::new() };
    let mut server = CanServer::new(
        Config::new("xcp_server").events(&EVENTS),
        memory,
        MonotonicClock,
    );
    let mut can = SocketCan::open(&ifname, 0x7E0, 0x7E1)?;
    println!(
        "xcp_demo_can on {ifname}  cmd 0x7E0  res 0x7E1  counter @ {:p}",
        demo_counter.as_ptr()
    );

    let period = Duration::from_millis(10);
    let mut next = Instant::now() + period;
    loop {
        let now = Instant::now();
        if now < next {
            can.poll(&mut server, next - now)?;
            continue;
        }
        next += period;
        if demo_enable.get() != 0 {
            demo_counter.update(|c| c.wrapping_add(1));
        }
        server.event(0, can.sender());
        can.poll(&mut server, Duration::ZERO)?;
    }
}
