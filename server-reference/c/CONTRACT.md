# Client/server contract (as implemented by the server)

Command codes and error codes follow the public pyxcp constants
(https://github.com/christoph2/pyxcp `pyxcp/master/errorhandler.py` and the
protocol command numbers published alongside them): CONNECT 0xFF through
ALLOC_ODT_ENTRY 0xD3, PID_RES 0xFF, PID_ERR 0xFE, ERR_CMD_UNKNOWN 0x20.
Multi-byte fields use the slave byte order announced by CONNECT, the same
layout pyxcp's master decodes.

Wire format
- XCP on Ethernet, TCP, default port **5555**. Frame = `LEN u16 LE | CTR u16 LE | packet`.
  The slave's CTR counts all frames it sends (RES and DAQ). UDP uses the same frame but is not part of this slice.
- XCP on SxI (Serial): the same `LEN u16 LE | CTR u16 LE | packet` framing, no checksum, 115200 8N1 in the examples.
  A partial frame is discarded after 100 ms of silence.
- XCP on CAN (Linux SocketCAN): one raw packet per classic CAN frame, MAX_CTO = MAX_DTO = 8.
  Default IDs: master to slave (command) `0x7E0`, slave to master (response and DAQ) `0x7E1`, standard 11-bit.
  `xcp_socketcan_init(ifname, cmd_id, res_id)` / `xcp_socketcan_poll`. No Ethernet header on CAN.
- Multi-byte fields inside packets use the slave's byte order, reported in CONNECT (`COMM_MODE_BASIC` bit 0).
  Address granularity BYTE. Standard communication model only (no block / interleaved mode).

Commands
- CONNECT, DISCONNECT, GET_STATUS, SYNCH, GET_COMM_MODE_INFO, GET_ID (types 0 and 1, then UPLOAD),
  SET_MTA, UPLOAD, SHORT_UPLOAD, BUILD_CHECKSUM (XCP_ADD_11), DOWNLOAD, SHORT_DOWNLOAD,
  SET_CAL_PAGE / GET_CAL_PAGE (single page 0),
  FREE_DAQ, ALLOC_DAQ, ALLOC_ODT, ALLOC_ODT_ENTRY, SET_DAQ_PTR, WRITE_DAQ, SET_DAQ_LIST_MODE,
  GET_DAQ_LIST_MODE, START_STOP_DAQ_LIST, START_STOP_SYNCH, GET_DAQ_CLOCK, GET_DAQ_PROCESSOR_INFO,
  GET_DAQ_RESOLUTION_INFO, GET_DAQ_EVENT_INFO (name via UPLOAD).
- The standard command set from SET_REQUEST (0xF9) down through TIME_CORRELATION_PROPERTIES (0xC6)
  is recognized. Numbers match pyxcp's public `Command` enum.
  - No resource is protected: GET_SEED returns length 0, UNLOCK returns protection status 0.
  - TRANSPORT_LAYER_CMD and USER_CMD return ERR_OUT_OF_RANGE. Block download
    (DOWNLOAD_NEXT, DOWNLOAD_MAX) returns ERR_SEQUENCE because block mode is not offered.
  - One calibration segment and one page. GET_DAQ_LIST_INFO returns ERR_OUT_OF_RANGE
    (dynamic DAQ only, no predefined lists).
  - PROGRAM_START (0xD2) through PROGRAM_VERIFY (0xC8) return
    ERR_RESOURCE_TEMPORARY_NOT_ACCESSIBLE (0x33). The PGM bit is clear in CONNECT.
  - WRITE_DAQ_MULTIPLE repeats WRITE_DAQ elements (bit offset, size, extension, address).
  - TIME_CORRELATION_PROPERTIES returns one free-running slave clock.
  - Anything below 0xC6 answers `ERR_CMD_UNKNOWN` (0x20). No STIM.
- UPLOAD carries at most MAX_CTO-1 bytes, DOWNLOAD MAX_CTO-2, SHORT_DOWNLOAD MAX_CTO-8.

DAQ
- Dynamic lists only. DTO = `PID u8 | [timestamp u32, first ODT of a list only, if mode bit 0x10] | entries`.
  PID is the absolute ODT number; START_STOP_DAQ_LIST returns FIRST_PID of the list.
- Timestamp: 4 bytes, unit 1 µs, 1 tick (wraps after ~71 min); see GET_DAQ_RESOLUTION_INFO.
- Bit offset in WRITE_DAQ is ignored (pass 0xFF). Prescaler supported. Address extension is passed to the
  address hook, which ignores it by default.
- Defaults: AVR CTO 16 / DTO 32 / 2 lists / 4 ODTs / 16 entries; others CTO 248 / DTO 248 / 8 / 32 / 256;
  host demo CTO 248 / DTO 1400 / 16 / 64 / 1024. Read the real values from CONNECT.

Drop-in annotations
- `static uint32_t XCP_MEAS(name, "event");` and `static float XCP_CAL(name);` declare the object and a
  `xcp_symbol_t` in linker section `xcp_symbols` (`used`). `XCP_EVENT("event")` samples the DAQ lists
  bound to that name. `XCP_BEGIN(Serial)` / `XCP_POLL()` on Arduino. `XCP_BEGIN_TCP(port)` / `XCP_POLL()`
  on POSIX. `XCP_BEGIN_RTOS(io, stack, priority)` starts the FreeRTOS service task.
- `xcp_init` binds the section into event channels (first-seen order). `xcp_set_events` still overrides that list.
- Symbol record: name pointer, event pointer (empty for calibrations), kind (1 measurement, 2 calibration),
  type tag (0 = unknown), size u16, address pointer. Pointer width follows the ELF class. The host tool
  reads this section when the map has no types.

Addresses
- 32-bit XCP address = link address from the .map / ELF. On AVR the 0x800000 data-space offset is masked off,
  so map addresses can be used unchanged. The host demo is linked non-PIE for the same reason.

Host demo (`server-reference/c/build/xcp_demo [port]`, map at `server-reference/c/build/xcp_demo.map`, DWARF in the ELF)
- `demo_counter` uint32, measurement, +1 every 10 ms while enabled
- `demo_sine`    float32, measurement, `demo_gain * sin(2*pi*t)`, 1 Hz
- `demo_gain`    float32, calibration, default 1.0
- `demo_enable`  uint8,   calibration, default 1 (0 freezes the two measurements)
- Event 0 = "10ms", event 1 = "100ms". Station id "xcp_demo".
- Memory access outside the program image answers ERR_ACCESS_DENIED / ERR_WRITE_PROTECTED.

A2L generation hook
- `scripts/xcp_pio.py` runs `xcp-a2l --map <firmware.map> --elf <firmware.elf> --sym <firmware.sym> --out <firmware.a2l>`
  after linking when `xcp-a2l` (or the older name `xcp-a2lgen`) is on PATH. Variables get one map line each
  (`.data.<name>` / `.bss.<name>`, address + size) because the build uses `-fdata-sections`.
