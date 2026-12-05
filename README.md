# xcp-tooling

Tools for measuring and calibrating embedded software over XCP (ASAM MCD-1
XCP, the Universal Measurement and Calibration Protocol): a small C server to
build into the firmware, and Rust tools for the PC that talk to it.

The purpose is to make a variable in a running microcontroller visible and
tunable with two lines of code and no commercial tool: annotate the variable,
build, and plot or change it from the PC.

```c
#include <xcp.h>

static uint32_t XCP_MEAS(counter, "10ms");   /* a value to watch */
static float    XCP_CAL(gain);               /* a value to tune */

void setup() { XCP_BEGIN(Serial); }          /* or TCP, or a CAN driver */
void loop()  { XCP_POLL(); XCP_EVENT("10ms"); }
```

## What is here

| Folder | Contents |
| --- | --- |
| [`server/`](server) | The XCP server (slave) in portable C99, with no heap and no OS required: memory read and write, one calibration page, dynamic DAQ lists with timestamps. Ports for Arduino (serial, UDP), ESP32 (TCP), FreeRTOS, bare metal, POSIX (TCP and UDP) and Linux SocketCAN. It is laid out as an Arduino and PlatformIO library (`library.properties`, `library.json`), with examples in `server/examples` and host tests in `server/tests`. |
| [`server/CONTRACT.md`](server/CONTRACT.md) | The wire contract between server and client: framing per transport, the commands and their answers, DAQ packet layout, the annotation macros. |
| [`client/xcp-proto`](client/xcp-proto) | Rust library: the XCP master over TCP, serial and SocketCAN, DAQ decoding, and a mock server for tests. |
| [`client/xcp-a2l`](client/xcp-a2l) | Rust library and command line tool that writes the A2L file of a firmware build from its ELF file (DWARF types, the `xcp_symbols` section), linker map and `nm` listing. Also reads the A2L subset the client needs. |
| [`client/xcp-client`](client/xcp-client) | Rust desktop application (egui): connect, list and plot measurements, edit calibrations, set up DAQ, and a command log. |
| [`plans/`](plans) | The plan the first version was built from, with what is in and out of scope. |
| [`reference/`](reference) | Public documents on the protocol: the AUTOSAR XCP specification and the table of contents of the ASAM protocol layer standard. |

Not included: STIM, flash programming (PGM), seed and key, and Vector XL
hardware.

## Building

The server and its tests, on Linux (CMake and a C compiler):

```bash
cmake -S server -B server/build
```

```bash
cmake --build server/build
```

```bash
ctest --test-dir server/build
```

This also builds `server/build/xcp_demo`, a demo ECU on TCP port 5555 for
trying the client without hardware.

The client tools (Rust 1.95 or newer), from `client/`:

```bash
cargo test --workspace
```

```bash
cargo run --release -p xcp-client
```

An A2L file for a firmware build:

```bash
cargo run --release -p xcp-a2l -- --elf app.elf --map app.map --out app.a2l
```

In a PlatformIO project the library does this after each link, when `xcp-a2l`
is on `PATH` (`server/scripts/xcp_pio.py`).

## License

MIT, see [`LICENSE`](LICENSE).
