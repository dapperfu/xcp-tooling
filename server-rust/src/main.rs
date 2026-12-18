//! XCP demo server on Linux SocketCAN (default `vcan0`), Rust edition.
//! Feature parity with `server-c/demo.c`.
//!
//! Measurements (event `10ms`): `sig_sine`, `sig_square`, `sig_sawtooth`
//! (each `amplitude * wave(frequency * t - phase / 360)`, wave in -1..=1),
//! `counter_u8_value`, `counter_u16_value`.
//!
//! Calibrations, per wave `sine`, `square`, `sawtooth`:
//! `<wave>_amplitude` (default 1), `<wave>_frequency` in Hz (default 1),
//! `<wave>_phase` lag in degrees (default 0).
//!
//! Counters: `counter_u8` increments every 0.5 s, `counter_u16` every
//! 0.05 s; both wrap. They are calibrations, so a master can write any start
//! value; the `_value` measurements mirror them for DAQ.
//!
//! Transports, both at once: SocketCAN (CAN id 0x7E0 for commands, 0x7E1 for
//! responses) and XCP on Ethernet, TCP and UDP on 0.0.0.0:5555. One master
//! at a time: a CONNECT on either transport takes the session over.

use std::f64::consts::TAU;
use std::time::{Duration, Instant};

use xcp_server::net::{Ethernet, MonotonicClock};
use xcp_server::socketcan::SocketCan;
use xcp_server::{
    Config, Event, Server, Transmit, Unit, Unrestricted, Xcp, calibration, measurement,
};

static EV_10MS: Event = Event::new(c"10ms", 10, Unit::Ms1);
static EVENTS: [&Event; 1] = [&EV_10MS];

/// Tick of the main loop, seconds.
const TICK_S: f64 = 0.01;
/// Ticks between `counter_u8` increments (0.5 s).
const U8_TICKS: u32 = 50;
/// Ticks between `counter_u16` increments (0.05 s).
const U16_TICKS: u32 = 5;

/// Sine wave.
#[measurement(event = EV_10MS)]
static sig_sine: f32 = 0.0;
/// Square wave, 50 % duty.
#[measurement(event = EV_10MS)]
static sig_square: f32 = 0.0;
/// Sawtooth wave, rising.
#[measurement(event = EV_10MS)]
static sig_sawtooth: f32 = 0.0;
/// Mirror of `counter_u8`.
#[measurement(event = EV_10MS)]
static counter_u8_value: u8 = 0;
/// Mirror of `counter_u16`.
#[measurement(event = EV_10MS)]
static counter_u16_value: u16 = 0;

/// Sine amplitude (peak).
#[calibration]
static sine_amplitude: f32 = 1.0;
/// Sine frequency in Hz.
#[calibration]
static sine_frequency: f32 = 1.0;
/// Sine phase lag in degrees.
#[calibration]
static sine_phase: f32 = 0.0;
/// Square amplitude (peak).
#[calibration]
static square_amplitude: f32 = 1.0;
/// Square frequency in Hz.
#[calibration]
static square_frequency: f32 = 1.0;
/// Square phase lag in degrees.
#[calibration]
static square_phase: f32 = 0.0;
/// Sawtooth amplitude (peak).
#[calibration]
static sawtooth_amplitude: f32 = 1.0;
/// Sawtooth frequency in Hz.
#[calibration]
static sawtooth_frequency: f32 = 1.0;
/// Sawtooth phase lag in degrees.
#[calibration]
static sawtooth_phase: f32 = 0.0;
/// Counter, +1 every 0.5 s, wraps at 255; write to set the next start value.
#[calibration]
static counter_u8: u8 = 0;
/// Counter, +1 every 0.05 s, wraps at 65535; write to set the next start value.
#[calibration]
static counter_u16: u16 = 0;

/// Classic CAN packets, and the C server's default DAQ pool.
type CanServer = Server<Unrestricted, MonotonicClock, 8, 8, 8, 32, 256>;

/// Default XCP on Ethernet port.
const XCP_PORT: u16 = 5555;

/// The transport that holds the XCP session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    None,
    Can,
    Eth,
}

/// The server as seen by one transport: a CONNECT takes the session, and
/// only the session's transport may command it or drop it.
struct Via<'a> {
    server: &'a mut CanServer,
    owner: &'a mut Link,
    me: Link,
}

impl Xcp for Via<'_> {
    fn command(&mut self, packet: &[u8], tx: &mut dyn Transmit) {
        if packet.first() == Some(&0xFF) {
            if *self.owner != self.me {
                self.server.disconnect();
            }
            *self.owner = self.me;
        }
        if *self.owner == self.me {
            self.server.command(packet, tx);
        }
    }
    fn event(&mut self, event: u16, tx: &mut dyn Transmit) {
        self.server.event(event, tx);
    }
    fn disconnect(&mut self) {
        if *self.owner == self.me {
            self.server.disconnect();
            *self.owner = Link::None;
        }
    }
    fn is_connected(&self) -> bool {
        *self.owner == self.me && self.server.is_connected()
    }
    fn max_cto(&self) -> usize {
        self.server.max_cto()
    }
}

/// Advance a cycle position in 0..1 by one tick at `freq` Hz. Non-finite or
/// negative frequencies hold it.
fn advance(cycle: f64, freq: f32) -> f64 {
    let f = f64::from(freq);
    if !f.is_finite() || f <= 0.0 {
        return cycle;
    }
    (cycle + f * TICK_S).rem_euclid(1.0)
}

/// Position in 0..1 after a phase lag in degrees.
fn lagged(cycle: f64, phase_deg: f32) -> f64 {
    let ph = f64::from(phase_deg);
    let ph = if ph.is_finite() { ph } else { 0.0 };
    (cycle - ph / 360.0).rem_euclid(1.0)
}

fn sine(p: f64) -> f32 {
    (TAU * p).sin() as f32
}

fn square(p: f64) -> f32 {
    if p < 0.5 { 1.0 } else { -1.0 }
}

fn sawtooth(p: f64) -> f32 {
    (2.0 * p - 1.0) as f32
}

fn parse_id(s: Option<String>, default: u32) -> u32 {
    s.and_then(
        |s| match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(h) => u32::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        },
    )
    .unwrap_or(default)
}

fn main() -> std::io::Result<()> {
    if std::env::args().skip(1).any(|a| a == "-h" || a == "--help") {
        println!(
            "Usage: xcp-demo-rust [ifname] [cmd_id] [res_id]

Arguments:
  ifname       SocketCAN interface (default: vcan0)
  cmd_id       CAN id of master commands (default: 0x7E0, hex with 0x)
  res_id       CAN id of server responses (default: 0x7E1, hex with 0x)

Options:
  -h, --help   show this help"
        );
        return Ok(());
    }
    let mut args = std::env::args().skip(1);
    let ifname = args.next().unwrap_or_else(|| "vcan0".into());
    let cmd_id = parse_id(args.next(), 0x7E0);
    let res_id = parse_id(args.next(), 0x7E1);

    // SAFETY: a host demo; the master is trusted to use the addresses of the
    // annotated variables from the A2L file.
    let memory = unsafe { Unrestricted::new() };
    let mut server = CanServer::new(
        Config::new("xcp_demo_rust").events(&EVENTS),
        memory,
        MonotonicClock,
    );
    let mut can = SocketCan::open(&ifname, cmd_id, res_id)?;
    let mut eth = Ethernet::bind(XCP_PORT)?;
    println!(
        "xcp-demo-rust on {ifname}  cmd {cmd_id:#X}  res {res_id:#X}  and 0.0.0.0:{XCP_PORT} TCP/UDP"
    );
    let mut owner = Link::None;

    let period = Duration::from_millis(10);
    let mut next = Instant::now() + period;
    let (mut c_sine, mut c_square, mut c_saw) = (0.0f64, 0.0f64, 0.0f64);
    let mut tick: u32 = 0;
    loop {
        let now = Instant::now();
        if now < next {
            // CAN gets the wait; Ethernet is checked without blocking, so
            // neither starves (latency at most one 1 ms slice).
            let slice = (next - now).min(Duration::from_millis(1));
            poll_all(&mut can, &mut eth, &mut server, &mut owner, slice)?;
            continue;
        }
        next += period;

        sig_sine.set(sine_amplitude.get() * sine(lagged(c_sine, sine_phase.get())));
        sig_square.set(square_amplitude.get() * square(lagged(c_square, square_phase.get())));
        sig_sawtooth.set(sawtooth_amplitude.get() * sawtooth(lagged(c_saw, sawtooth_phase.get())));
        counter_u8_value.set(counter_u8.get());
        counter_u16_value.set(counter_u16.get());
        match owner {
            Link::Can => server.event(0, can.sender()),
            Link::Eth => server.event(0, eth.sender()),
            Link::None => {}
        }

        c_sine = advance(c_sine, sine_frequency.get());
        c_square = advance(c_square, square_frequency.get());
        c_saw = advance(c_saw, sawtooth_frequency.get());
        tick = tick.wrapping_add(1);
        if tick % U8_TICKS == 0 {
            counter_u8.update(|v| v.wrapping_add(1));
        }
        if tick % U16_TICKS == 0 {
            counter_u16.update(|v| v.wrapping_add(1));
        }
        poll_all(&mut can, &mut eth, &mut server, &mut owner, Duration::ZERO)?;
    }
}

fn poll_all(
    can: &mut SocketCan,
    eth: &mut Ethernet,
    server: &mut CanServer,
    owner: &mut Link,
    wait: Duration,
) -> std::io::Result<()> {
    can.poll(
        &mut Via {
            server,
            owner,
            me: Link::Can,
        },
        wait,
    )?;
    eth.poll(
        &mut Via {
            server,
            owner,
            me: Link::Eth,
        },
        Duration::ZERO,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waves_stay_in_unit_range() {
        for i in 0..1000 {
            let p = f64::from(i) / 1000.0;
            for v in [sine(p), square(p), sawtooth(p)] {
                assert!((-1.0..=1.0).contains(&v));
            }
        }
        assert_eq!(square(0.25), 1.0);
        assert_eq!(square(0.75), -1.0);
        assert!((sine(0.25) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn advance_and_lag() {
        assert!((advance(0.995, 1.0) - 0.005).abs() < 1e-9);
        assert_eq!(advance(0.3, 0.0), 0.3);
        assert_eq!(advance(0.3, f32::NAN), 0.3);
        assert!((lagged(0.0, 90.0) - 0.75).abs() < 1e-9);
        assert!((lagged(0.5, -90.0) - 0.75).abs() < 1e-9);
    }
}
