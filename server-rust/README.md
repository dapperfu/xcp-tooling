# XCP server in Rust

The XCP server (slave) of [`../server`](../server) again, in Rust: `no_std`,
no heap, no RTOS required. This is stage 1 of
[`plans/xcp-server-rust.md`](../plans/xcp-server-rust.md): the same commands,
responses and DAQ packets as the C core, which a test compares on random
command streams.

| Crate | Contents |
| --- | --- |
| [`xcp-wire`](xcp-wire) | The packets of the protocol, for a server and for a master: `Command` and `Response` with `parse` and `encode` in either byte order, and the codes under them. |
| [`xcp-server`](xcp-server) | The server. The core does no I/O; the transports are cargo features. |
| [`xcp-server-macros`](xcp-server-macros) | `#[measurement]` and `#[calibration]`, re-exported by `xcp-server`. |

## Use

```rust
use xcp_server::{Config, Event, NoClock, Server, Unit, Unrestricted, calibration, measurement};

static EV_10MS: Event = Event::new(c"10ms", 10, Unit::Ms1);
static EVENTS: [&Event; 1] = [&EV_10MS];

#[measurement(event = EV_10MS)]
static counter: u32 = 0;              // a value to watch
#[calibration]
static gain: f32 = 1.0;               // a value to tune

// CTO 8, DTO 8, and a DAQ pool of 4 lists, 16 ODTs and 64 entries.
let mut xcp: Server<_, _, 8, 8, 4, 16, 64> =
    Server::new(Config::new("my_ecu").events(&EVENTS), unsafe { Unrestricted::new() }, NoClock);

loop {
    // for each packet from the master; `tx` sends one packet back
    xcp.command(&packet, &mut tx);
    // every 10 ms
    counter.update(|c| c.wrapping_add(1));
    xcp.event(0, &mut tx);
}
```

An annotated variable is a `Var<T>` with `get`, `set` and `update`. Its value
has the variable's name as its symbol, and a record in the `xcp_symbols`
section with the layout of the C macros `XCP_MEAS` and `XCP_CAL`, so
`xcp-a2l` writes the A2L file of a Rust image as it does for a C one. The
linker must keep that section: `KEEP(*(xcp_symbols))` in a linker script, or
`-z nostart-stop-gc` on a host (see `xcp-server/build.rs`).

What depends on the target is a trait:

| Trait | Covers | In the C server |
| --- | --- | --- |
| `Memory` | which addresses the master may read and write, and how | `XCP_READ_ALLOWED`, `XCP_WRITE_ALLOWED`, `XCP_ADDR_TO_PTR` |
| `Clock` | the DAQ timestamp, its unit and ticks; `NoClock` for none | `xcp_port_timestamp`, `XCP_ENABLE_TIMESTAMP` |
| `Transmit` | sending one packet | `xcp_send_fn` |

## Transports

| Feature | Module | For |
| --- | --- | --- |
| (none) | `frame` | the `LEN CTR` frame of serial lines and Ethernet, and the deframer |
| `embedded-can` | `can` | CAN with an `embedded-can` driver |
| `embedded-io` | `sxi` | a serial line with `embedded-io` |
| `critical-section` | `Shared` | one server used by the main loop and by interrupts |
| `std` | `net`, `socketcan`, `task` | TCP and UDP, Linux SocketCAN, and a service with a command thread and an event thread (the counterpart of the FreeRTOS port) |

## Build and test

From the repository root (`make help`):

```bash
make server-rust
```

```bash
make test-server-rust
```

```bash
make demo-rust
```

The tests need a C compiler: `tests/differential.rs` compiles
`server/src/xcp_core.c` in six configurations and sends 150 random streams of
commands, events and disconnects to each and to the Rust core. Responses, DAQ
packets and the memory afterwards must be equal. `tests/transports.rs` covers
the framing and each transport except SocketCAN. `xcp-wire/tests/packets.rs`
checks the packets against known bytes in both byte orders, and that `parse`
reads what `encode` writes. `make test-server-rust` also
runs the C server's host test (`server/tests/test_demo.py`) against the Rust
demo ECU, and the master of `client/xcp-proto`, which builds and reads its
packets with `xcp-wire` too (`client/xcp-proto/tests/demo_ecu.rs`).

## Differences from the C server

- After GET_ID and GET_DAQ_EVENT_INFO the C core points the MTA at a text in
  its image; UPLOAD can then read on past the text's end. Here UPLOAD answers
  `ERR_ACCESS_DENIED` there.
- Event channels are `Event` values; the server is given their list. The C
  server can also collect the event names from the `xcp_symbols` records
  (`xcp_symbols_bind`). Here a wrong event in `#[measurement]` does not
  compile.
- The DAQ pool sizes and packet sizes are const parameters of `Server`, so one
  program can hold servers of different sizes.

## Not done yet

- `xcp-wire` does not model the responses to GET_SEGMENT_INFO,
  GET_SEGMENT_MODE and TIME_CORRELATION_PROPERTIES, nor the packets of the
  programming commands. The server answers the first three with the bytes of
  the C server.
- The SocketCAN transport is built but was not run: it needs a `vcan`
  interface.
- The DEVKIT-MPC5744P example still uses its own copy of the server.
- Stages 2 and 3 of the plan: seed and key, block transfer, pages, STIM,
  programming, resume mode, the AUTOSAR interface.
