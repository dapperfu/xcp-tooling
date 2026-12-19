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
| [`server-c/`](server-c), [`server-rust/`](server-rust) | Two demo servers with the same signals, served at once over XCP on CAN (`vcan0`, ids 0x7E0/0x7E1) and XCP on Ethernet (TCP and UDP on 0.0.0.0:5555; one master at a time, a CONNECT takes over), one on the C reference core and one on the Rust one. Measurements `sig_sine`, `sig_square`, `sig_sawtooth`, `counter_u8_value`, `counter_u16_value`; calibrations `<wave>_amplitude` (1), `<wave>_frequency` in Hz (1), `<wave>_phase` lag in degrees (0), and the counters `counter_u8` (+1 every 0.5 s) and `counter_u16` (+1 every 0.05 s), which wrap and can be written to any value. Each writes its A2L to `demo.a2l` in its folder. |
| [`server-reference/c/`](server-reference/c) | The XCP server (slave) in portable C99, with no heap and no OS required: memory read and write, one calibration page, dynamic DAQ lists with timestamps. Ports for Arduino (serial, UDP), ESP32 (TCP), FreeRTOS, bare metal, POSIX (TCP and UDP) and Linux SocketCAN. It is laid out as an Arduino and PlatformIO library (`library.properties`, `library.json`), with examples in `server-reference/c/examples` and host tests in `server-reference/c/tests`. |
| [`server-reference/c/CONTRACT.md`](server-reference/c/CONTRACT.md) | The wire contract between server and client: framing per transport, the commands and their answers, DAQ packet layout, the annotation macros. |
| [`server-reference/rust/`](server-reference/rust) | The same server in Rust (`no_std`, no heap): crates `xcp-server`, `xcp-wire` and `xcp-server-macros`, with `#[measurement]` and `#[calibration]` in place of the C macros, and transports for `embedded-can`, `embedded-io`, TCP, UDP and SocketCAN. It is tested against the C core. See its [README](server-reference/rust/README.md). |
| [`client/xcp-proto`](client/xcp-proto) | Rust library: the XCP master over TCP, serial and SocketCAN, DAQ decoding, and a mock server for tests. Its packets are those of `server-reference/rust/xcp-wire`, the crate the Rust server uses. |
| [`client/xcp-a2l`](client/xcp-a2l) | Rust library and command line tool that writes the A2L file of a firmware build from its ELF file (DWARF types, the `xcp_symbols` section), linker map and `nm` listing. Also reads the A2L subset the client needs. |
| [`client/xcp-client`](client/xcp-client) | Rust desktop application (egui): connect, list and plot measurements, edit calibrations, set up DAQ, and a command log. |
| [`plans/`](plans) | The plan the first version was built from, with what is in and out of scope, and the plan of the Rust server. |
| [`reference/`](reference) | Public documents on the protocol: the AUTOSAR XCP specification and the table of contents of the ASAM protocol layer standard. |

Not included: STIM, flash programming (PGM), seed and key, and Vector XL
hardware.

## Building

The top-level `Makefile` runs the build and housekeeping tasks; `make` alone
lists them. It needs CMake and a C compiler for the server (Linux) and Rust
1.95 or newer for the client tools and the Rust server.

| Command | Result |
| --- | --- |
| `make setup` | prepare a fresh checkout: git submodules, rustfmt and clippy |
| `make build` | the server into `server-reference/c/build`, the Rust server into `server-reference/rust/target/release`, the client tools into `client/target/release` (`make server`, `make server-rust`, `make client` for one of them) |
| `make test` | the server's tests (ctest, and the Rust master against its demo ECU), the Rust server's (`make test-server-rust`: against the C core, its transports, its demo ECU) and the client's (`cargo test`) |
| `make run-demo-c`, `make run-demo-rust` | bring up `vcan0` (`CAN_IF=...`, needs sudo the first time) and run the C or Rust demo server; then `make run A2L=server-c/demo.a2l` (or `server-rust/demo.a2l`) |
| `make demo` | run `xcp_demo`, a demo ECU on TCP and UDP port 5555 (`PORT=...`), for trying the client without hardware; `make demo-rust` runs the one of the Rust server |
| `make run` | run the desktop client |
| `make install` | install `xcp-a2l` and `xcp-client` into `~/.cargo/bin` (`PREFIX=...`) |
| `make deb` | `.deb` of the host tools and the two demo servers, installed under `/opt/e200-tooling` with each program on `PATH` |
| `make fmt`, `make lint` | format the Rust code, run clippy |
| `make check` | format check, clippy and all tests |
| `make clean` | remove `server-reference/c/build`, `server-reference/rust/target`, `client/target` and the `.deb` |

`make deb` writes `build/deb/e200-tooling_<version>_<arch>.deb`. It packages
the PC programs `xcp-a2l` and `xcp-client` and the demo servers `xcp_demo_c`
and `xcp-demo-rust`. Their A2L files are `/opt/e200-tooling/share/a2l/<program>.a2l`
and their client sessions `/opt/e200-tooling/share/examples/<demo>/client.toml`. Installing that package puts the
programs in `/opt/e200-tooling/bin`, links them from `/usr/bin` so they are on
the default `PATH`, and adds `/opt/e200-tooling/bin` to `PATH` for login shells:

```bash
sudo apt install ./build/deb/e200-tooling_*_*.deb
```

`apt` also installs the desktop libraries `xcp-client` loads.

An A2L file for a firmware build, once `xcp-a2l` is installed:

```bash
xcp-a2l --elf app.elf --map app.map --out app.a2l
```

In a PlatformIO project the library does this after each link, when `xcp-a2l`
is on `PATH` (`server-reference/c/scripts/xcp_pio.py`).

## License

MIT, see [`LICENSE`](LICENSE).
