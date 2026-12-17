//! XCP host server on Linux SocketCAN (real or virtual) with three test
//! signals and three LEDs.
//!
//! Measurements (event `10ms`), each 1 Hz and in the range 0..=1:
//! `sig_sine`, `sig_square`, `sig_sawtooth`.
//!
//! Calibrations: `led_1`, `led_2`, `led_3` (0 = off, 1 = on). The server
//! prints a line whenever an LED changes, and mirrors their state into the
//! measurement `led_state` (bit 0 = LED 1, bit 1 = LED 2, bit 2 = LED 3).
//!
//! ```text
//! sudo ip link add dev vcan0 type vcan && sudo ip link set up vcan0
//! cargo run --release --example signals_can --features std -- vcan0
//! ```
//!
//! The master uses command identifier 0x7E0 and response identifier 0x7E1
//! (override with `-- <ifname> <cmd_id> <res_id>`, hex accepted with `0x`).
//! The A2L file is `examples/signals_can.a2l`, written by `xcp-a2l` from this
//! example's ELF (`make a2l-signals` at the repository root).

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use xcp_server::net::MonotonicClock;
use xcp_server::socketcan::SocketCan;
use xcp_server::{Config, Event, Server, Unit, Unrestricted, calibration, measurement};

static EV_10MS: Event = Event::new(c"10ms", 10, Unit::Ms1);
static EVENTS: [&Event; 1] = [&EV_10MS];

/// Sine wave, 1 Hz, 0..=1.
#[measurement(event = EV_10MS)]
static sig_sine: f32 = 0.5;
/// Square wave, 1 Hz, 0 or 1, 50 % duty.
#[measurement(event = EV_10MS)]
static sig_square: f32 = 1.0;
/// Sawtooth wave, 1 Hz, rising 0..1.
#[measurement(event = EV_10MS)]
static sig_sawtooth: f32 = 0.0;
/// LED states as bits: bit 0 = LED 1, bit 1 = LED 2, bit 2 = LED 3.
#[measurement(event = EV_10MS)]
static led_state: u8 = 0;

/// LED 1 enable (0 = off, 1 = on).
#[calibration]
static led_1: u8 = 0;
/// LED 2 enable (0 = off, 1 = on).
#[calibration]
static led_2: u8 = 0;
/// LED 3 enable (0 = off, 1 = on).
#[calibration]
static led_3: u8 = 0;

/// Classic CAN packets, and the C server's default DAQ pool.
type CanServer = Server<Unrestricted, MonotonicClock, 8, 8, 8, 32, 256>;

/// The three waves at phase `p` in 0..1 of a 1 Hz period.
fn waves(p: f32) -> (f32, f32, f32) {
    let sine = 0.5 + 0.5 * (TAU * p).sin();
    let square = if p < 0.5 { 1.0 } else { 0.0 };
    (sine, square, p)
}

fn parse_id(s: Option<String>, default: u32) -> u32 {
    s.and_then(|s| match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    })
    .unwrap_or(default)
}

fn main() -> std::io::Result<()> {
    if std::env::args().skip(1).any(|a| a == "-h" || a == "--help") {
        println!(
            "Usage: signals_can [ifname] [cmd_id] [res_id]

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
        Config::new("xcp_signals").events(&EVENTS),
        memory,
        MonotonicClock,
    );
    let mut can = SocketCan::open(&ifname, cmd_id, res_id)?;
    println!("xcp_signals on {ifname}  cmd {cmd_id:#X}  res {res_id:#X}");

    let start = Instant::now();
    let period = Duration::from_millis(10);
    let mut next = start + period;
    let mut leds_seen = 0u8;
    loop {
        let now = Instant::now();
        if now < next {
            can.poll(&mut server, next - now)?;
            continue;
        }
        next += period;

        let phase = (now - start).as_secs_f64().fract() as f32;
        let (sine, square, saw) = waves(phase);
        sig_sine.set(sine);
        sig_square.set(square);
        sig_sawtooth.set(saw);

        let leds = [led_1.get(), led_2.get(), led_3.get()]
            .iter()
            .enumerate()
            .fold(0u8, |acc, (i, &on)| acc | (u8::from(on != 0) << i));
        led_state.set(leds);
        if leds != leds_seen {
            let show = |i: u8| if leds & (1 << i) != 0 { "ON " } else { "off" };
            println!("LED1 {}  LED2 {}  LED3 {}", show(0), show(1), show(2));
            leds_seen = leds;
        }

        server.event(0, can.sender());
        can.poll(&mut server, Duration::ZERO)?;
    }
}

#[cfg(test)]
mod tests {
    use super::waves;

    #[test]
    fn waves_stay_in_range() {
        for i in 0..1000 {
            let (a, b, c) = waves(i as f32 / 1000.0);
            for v in [a, b, c] {
                assert!((0.0..=1.0).contains(&v));
            }
        }
        assert_eq!(waves(0.25).1, 1.0);
        assert_eq!(waves(0.75).1, 0.0);
        assert!((waves(0.25).0 - 1.0).abs() < 1e-6);
    }
}
