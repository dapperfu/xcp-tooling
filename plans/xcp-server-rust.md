# XCP server in Rust

A `no_std` Rust server (slave) beside the C one in `server/`. It is built in stages: first the exact behaviour of the C server, then the parts of the standard the C server leaves out, then the AUTOSAR module interface.

## Scope and its limit

"The same as the C server" and "the reference manuals are implemented" are two scopes. The C server leaves out STIM, flash programming, seed and key, block transfer and more than one calibration page (`plans/xcp-client-server.md`). Stage 1 delivers the first scope, stages 2 and 3 the second.

`reference/` holds the full AUTOSAR specification (`AUTOSAR_CP_SWS_XCP.pdf`, 90 `SWS_Xcp` requirement IDs) but only the table of contents of the ASAM protocol layer standard. Packet layouts beyond what the C server implements must come from the full ASAM text or from public stacks (pyxcp), as `server/CONTRACT.md` already does. Until the full text is at hand, stage 2 work can be checked against pyxcp only, not against the standard.

## Crates

A cargo workspace `server-rust/`, separate from `client/` because it builds for bare-metal targets.

| Crate | Contents |
| --- | --- |
| `xcp-wire` | `no_std`. Command, error, event and service request codes; typed packets with `parse` and `encode` for both byte orders. `client/xcp-proto` moves to it, so master and server share one definition. |
| `xcp-server` | `no_std`, no heap. The protocol core: session state machine, memory transfer, calibration, DAQ. It does no I/O. |
| `xcp-server-macros` | `#[measurement(event = EV_10MS)]` and `#[calibration]` on a `static`. Each emits an `xcp_symbol_t` record in section `xcp_symbols`, with the layout of `XCP_MEAS` / `XCP_CAL`, so `xcp-a2l` reads Rust and C images alike. |
| Transport adapters | Behind cargo features of `xcp-server`: `embedded-can` (one packet per frame), `embedded-io` (SxI), std TCP and UDP, Linux SocketCAN. The `LEN | CTR` framing and the deframer are here. |

## Core interface

The core takes a packet and a sink; it owns no hardware.

```rust
pub struct Server<M, C, const CTO: usize, const DTO: usize,
                  const DAQ: usize, const ODT: usize, const ENTRY: usize> { /* ... */ }

impl<...> Server<...> {
    pub const fn new(config: Config, memory: M, clock: C) -> Self;
    /// One command packet from the master; responses go to `tx`.
    pub fn command(&mut self, cto: &[u8], tx: &mut impl Transmit);
    /// Sample the running DAQ lists of an event channel.
    pub fn event(&mut self, event: EventId, tx: &mut impl Transmit);
    pub fn disconnect(&mut self);
}
```

What depends on the target is a trait. The server is generic over each, with a type that means "not present" as the default.

| Trait | Covers | C counterpart |
| --- | --- | --- |
| `Memory` (unsafe trait) | read, write, checksum, address extension to pointer | `XCP_READ_ALLOWED`, `XCP_WRITE_ALLOWED`, `XCP_ADDR_TO_PTR` |
| `Clock` | DAQ timestamp, unit and ticks | `xcp_port_timestamp`, `XCP_TIMESTAMP_UNIT` |
| `Transmit` | send one packet | `xcp_send_fn` |
| `Lock` | commands and events in different contexts; default `critical-section` | `XCP_ENABLE_LOCK`, `xcp_port_lock` |
| `Security` | seed and key per resource | none |
| `Pages` | segments, pages, switching, copy, freeze | single page only |
| `Flash` | programming (PGM) | none |
| `Nvm` | stored calibration and DAQ configuration, resume mode | none |
| `Stim` | stimulation direction of DAQ lists | none |

A trait that is not present clears its resource bit in CONNECT, and its commands answer as the C server answers them today. Stage 1 is therefore the configuration with `Memory`, `Clock`, `Transmit` and `Lock` only.

Other rules:

- Commands are an enum from `xcp-wire`; a handler returns `Result<Response, ErrorCode>`. No command code or offset appears in `xcp-server`.
- Event channels are values: `static EV_10MS: Event = Event::new("10ms", 10, Unit::Ms);`. The macro refers to them, so a misspelled event name fails the build.
- `event()` may run in an interrupt. The DAQ sampler is a handle split from the server and guarded by `Lock`.
- No `unsafe` outside the `Memory` implementations and the macro's generated statics.

## Stages

1. **C parity.** Every command of `xcp_core.c` with the same responses and error codes; dynamic DAQ with prescaler and timestamp; the transports of the C server (serial, TCP, UDP, CAN); a task-based integration as the counterpart of the FreeRTOS port; the annotation macros; a POSIX demo that the existing `server/tests/test_demo.py` and the desktop client accept. The starting point is the server written for the DEVKIT-MPC5744P Rust example (`rust/devkit-mpc5744p/src/xcp.rs` in DEVKIT-MPC5744P-Examples), which matches the C core for classic CAN.
2. **The rest of the protocol layer**, one trait at a time: seed and key; block transfer; several pages with freeze; STIM; flash programming; stored DAQ and resume mode; event and service request packets; predefined DAQ lists; GET_VERSION; time correlation. Each needs the full ASAM text or a public reference for its packets.
3. **AUTOSAR interface.** A thin layer with the module's functions (`init`, `main_function`, `rx_indication`, `tx_confirmation`, `trigger_transmit`, `set_transmission_mode`) and its configuration containers as a `Config` value. FlexRay is a transport adapter without a driver.

## Proof

- **Differential test against the C core.** Random command streams go to `xcp_core.c` and to the Rust core, both with the same memory window; responses, DAQ packets and the memory afterwards must be identical. A first version of this test compared the DEVKIT module with the C core on 500 streams and found no difference. It moves into `server-rust/tests`.
- **The existing master.** `client/xcp-proto` and its tests run against the Rust server over TCP and SocketCAN.
- **Traceability.** A table maps each command section of the ASAM table of contents and each `SWS_Xcp` ID to a test, or to "not applicable" with the reason.
- **On a target.** The DEVKIT example moves to the crate and its QEMU test (`qemu_test.py`) still passes.

## Status

Stage 1 is in `server-rust/` (see its README), with these parts of it open:

- `xcp-wire` has the typed commands and responses; the core, and the master and mock server of `client/xcp-proto`, use them. Three responses are not modelled (GET_SEGMENT_INFO, GET_SEGMENT_MODE, TIME_CORRELATION_PROPERTIES): the C server's bytes for them could not be checked against the standard's text.
- There is no `Lock` trait. A server shared with interrupts is wrapped in `Shared` (critical-section); on a host the task service holds it in a mutex.
- The SocketCAN transport has not been run, for lack of a `vcan` interface.
- There is no traceability table yet.

Checked: the DEVKIT-MPC5744P example `buttons_pot_can` on the crate, with its QEMU test and an A2L file from its image (in DEVKIT-MPC5744P-Examples); the master of `client/xcp-proto` against the C and the Rust demo (`tests/demo_ecu.rs`), the differential test (six configurations, 150 streams each, no difference), `server/tests/test_demo.py` against the Rust demo over TCP and UDP, `xcp-a2l` on the Rust demo image, and a `no_std` build of the library for the big-endian e200 target of the DEVKIT.

## Out of this plan

Software debugging over XCP (a separate ASAM standard), XCP on USB, and a FlexRay driver.
