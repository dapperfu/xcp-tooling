//! XCP demo server on Linux SocketCAN (default `vcan0`) with three test
//! signals whose frequency and amplitude are calibration parameters.
//!
//! Measurements (event `10ms`): `sig_sine`, `sig_square`, `sig_sawtooth`,
//! each in `-amplitude..=amplitude`.
//!
//! Calibrations: `sine_freq_hz`, `sine_amplitude`, `square_freq_hz`,
//! `square_amplitude`, `sawtooth_freq_hz`, `sawtooth_amplitude`. A frequency
//! change keeps the wave's phase, so the signal does not jump.
//!
//! ```text
//! make run-demo          # brings up vcan0, builds, writes server/demo.a2l, runs
//! ```
//!
//! The master uses command identifier 0x7E0 and response identifier 0x7E1
//! (override with `<ifname> <cmd_id> <res_id>`, hex accepted with `0x`).

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use xcp_server::net::MonotonicClock;
use xcp_server::socketcan::SocketCan;
use xcp_server::{Config, Event, Server, Unit, Unrestricted, calibration, measurement};

static EV_10MS: Event = Event::new(c"10ms", 10, Unit::Ms1);
static EVENTS: [&Event; 1] = [&EV_10MS];

/// Sine wave, `-sine_amplitude..=sine_amplitude`.
#[measurement(event = EV_10MS)]
static sig_sine: f32 = 0.0;
/// Square wave, `±square_amplitude`, 50 % duty.
#[measurement(event = EV_10MS)]
static sig_square: f32 = 0.0;
/// Sawtooth wave, rising `-sawtooth_amplitude..sawtooth_amplitude`.
#[measurement(event = EV_10MS)]
static sig_sawtooth: f32 = 0.0;

/// Sine frequency in Hz.
#[calibration]
static sine_freq_hz: f32 = 1.0;
/// Sine amplitude (peak).
#[calibration]
static sine_amplitude: f32 = 1.0;
/// Square frequency in Hz.
#[calibration]
static square_freq_hz: f32 = 0.5;
/// Square amplitude (peak).
#[calibration]
static square_amplitude: f32 = 1.0;
/// Sawtooth frequency in Hz.
#[calibration]
static sawtooth_freq_hz: f32 = 0.25;
/// Sawtooth amplitude (peak).
#[calibration]
static sawtooth_amplitude: f32 = 1.0;

/// Classic CAN packets, and the C server's default DAQ pool.
type CanServer = Server<Unrestricted, MonotonicClock, 8, 8, 8, 32, 256>;

/// Advance a phase in 0..1 by `freq` Hz over `dt` seconds. Non-finite or
/// negative frequencies hold the phase.
fn advance(phase: f32, freq: f32, dt: f32) -> f32 {
    if !freq.is_finite() || freq <= 0.0 {
        return phase;
    }
    (phase + freq * dt).rem_euclid(1.0)
}

fn sine(p: f32) -> f32 {
    (TAU * p).sin()
}

fn square(p: f32) -> f32 {
    if p < 0.5 { 1.0 } else { -1.0 }
}

fn sawtooth(p: f32) -> f32 {
    2.0 * p - 1.0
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
            "Usage: xcp-demo-server [ifname] [cmd_id] [res_id]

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
        Config::new("xcp_demo_server").events(&EVENTS),
        memory,
        MonotonicClock,
    );
    let mut can = SocketCan::open(&ifname, cmd_id, res_id)?;
    println!("xcp-demo-server on {ifname}  cmd {cmd_id:#X}  res {res_id:#X}");

    let period = Duration::from_millis(10);
    let mut last = Instant::now();
    let mut next = last + period;
    let (mut p_sine, mut p_square, mut p_saw) = (0.0f32, 0.0f32, 0.0f32);
    loop {
        let now = Instant::now();
        if now < next {
            can.poll(&mut server, next - now)?;
            continue;
        }
        next += period;
        let dt = (now - last).as_secs_f32();
        last = now;

        p_sine = advance(p_sine, sine_freq_hz.get(), dt);
        p_square = advance(p_square, square_freq_hz.get(), dt);
        p_saw = advance(p_saw, sawtooth_freq_hz.get(), dt);
        sig_sine.set(sine_amplitude.get() * sine(p_sine));
        sig_square.set(square_amplitude.get() * square(p_square));
        sig_sawtooth.set(sawtooth_amplitude.get() * sawtooth(p_saw));

        server.event(0, can.sender());
        can.poll(&mut server, Duration::ZERO)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waves_stay_in_unit_range() {
        for i in 0..1000 {
            let p = i as f32 / 1000.0;
            for v in [sine(p), square(p), sawtooth(p)] {
                assert!((-1.0..=1.0).contains(&v));
            }
        }
        assert_eq!(square(0.25), 1.0);
        assert_eq!(square(0.75), -1.0);
        assert!((sine(0.25) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn advance_wraps_and_holds() {
        assert!((advance(0.9, 2.0, 0.1) - 0.1).abs() < 1e-6);
        assert_eq!(advance(0.3, 0.0, 1.0), 0.3);
        assert_eq!(advance(0.3, f32::NAN, 1.0), 0.3);
    }
}
