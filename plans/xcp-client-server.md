# XCP client and server

First slice is measurement and calibration: connect, dynamic DAQ plots, scalar (then array) calibration, DAQ configuration, and a command log. No STIM, flash programming, or seed-and-key.

Two workstreams share `server/CONTRACT.md` as the wire contract. One owns `client/`. One owns `server/`.

The server is a first-party C slave. Packet layouts follow public open-source stacks (pyxcp command IDs). Each command handler cites that source. The ASAM file in `reference/` is only a table of contents, so it is not treated as the packet spec.

## What the user drops in

```c
#include <xcp.h>

static uint32_t XCP_MEAS(counter, "10ms");
static float XCP_CAL(gain);

void setup() { XCP_BEGIN(Serial); }   /* or XCP_BEGIN_TCP(port), or a CAN driver */
void loop()  { XCP_POLL(); XCP_EVENT("10ms"); }
```

`XCP_MEAS` / `XCP_CAL` keep the object live and record name, type, and event in a linker section. The ECU still serves raw addresses (`SET_MTA`, `UPLOAD`, `SHORT_UPLOAD`, `DOWNLOAD`, `SHORT_DOWNLOAD`) and dynamic DAQ. The section exists so a host tool can emit an A2L when the map has no types.

Ports in this slice: Arduino AVR on Serial, ESP32 on TCP (PlatformIO), FreeRTOS task plus mutex, POSIX TCP demo. CAN is Linux SocketCAN on the client and on a POSIX slave used for tests. AVR stays serial; ESP32 TWAI is the embedded CAN port only if the TCP path is already green.

## Server

- `xcp.h` is the only include. Static config in `xcp_config.h` (MAX_CTO, MAX_DTO, DAQ counts, event names).
- Command set matches `client/xcp-proto` for connect, upload/download, checksum, one calibration page, and dynamic DAQ. Unknown PIDs return `ERR_CMD_UNKNOWN`.
- Transports: serial byte stream, TCP with `u16 LE length | u16 LE counter | packet`, SocketCAN CTO/DTO of 8 bytes.
- PlatformIO: `server/library.json`. A post-build script calls the Rust map/ELF tool and writes an `.a2l` next to the firmware.
- Host tests: C unit tests for the core, plus a test against the POSIX demo.

## Client

- `client/xcp-proto`: TCP, serial, and SocketCAN. UDP stays unwired for this slice.
- `client/xcp-a2l`: A2L subset (`MEASUREMENT`, `CHARACTERISTIC`, `COMPU_METHOD`, `RECORD_LAYOUT`, `MOD_COMMON`), GNU ld map, ELF/DWARF via `object` and `gimli`, A2L writer. CLI: `xcp-a2l --map app.map --elf app.elf -o app.a2l`.
- `client/xcp-client`: egui app (`eframe`, `egui_dock`, `egui_plot`, `rfd`) with connect, measurement list and plots, calibration editor, DAQ/event view, and a command log.

## Out of this slice

STIM, PGM, seed-and-key, UDP, Vector XL, and curves/maps beyond a raw array editor.
