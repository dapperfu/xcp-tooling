/* XCP demo server on Linux SocketCAN (default vcan0), C edition.
 * Feature parity with server-rust/src/main.rs.
 *
 * Measurements (event "10ms"): sig_sine, sig_square, sig_sawtooth
 * (amplitude * wave(frequency * t - phase / 360), wave in -1..1),
 * counter_u8_value, counter_u16_value.
 *
 * Calibrations, per wave sine, square, sawtooth: <wave>_amplitude (1),
 * <wave>_frequency in Hz (1), <wave>_phase lag in degrees (0).
 * counter_u8 increments every 0.5 s, counter_u16 every 0.05 s; both wrap,
 * and a master may write any start value.
 *
 * Transports, both at once (transport.c): SocketCAN (CAN id 0x7E0 for
 * commands, 0x7E1 for responses) and XCP on Ethernet, TCP and UDP on
 * 0.0.0.0:5555. One master at a time: a CONNECT takes the session over.
 */
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "xcp.h"
#include "waves.h"
#include "transport.h"

#define U8_TICKS 50u  /* 0.5 s */
#define U16_TICKS 5u  /* 0.05 s */

volatile float XCP_MEAS(sig_sine, "10ms");
volatile float XCP_MEAS(sig_square, "10ms");
volatile float XCP_MEAS(sig_sawtooth, "10ms");
volatile uint8_t XCP_MEAS(counter_u8_value, "10ms");
volatile uint16_t XCP_MEAS(counter_u16_value, "10ms");

volatile float XCP_CAL(sine_amplitude);
volatile float XCP_CAL(sine_frequency);
volatile float XCP_CAL(sine_phase);
volatile float XCP_CAL(square_amplitude);
volatile float XCP_CAL(square_frequency);
volatile float XCP_CAL(square_phase);
volatile float XCP_CAL(sawtooth_amplitude);
volatile float XCP_CAL(sawtooth_frequency);
volatile float XCP_CAL(sawtooth_phase);
volatile uint8_t XCP_CAL(counter_u8);
volatile uint16_t XCP_CAL(counter_u16);

static const xcp_event_desc_t events[] = {
    { "10ms", 10, 6 },
};

uint32_t xcp_port_timestamp(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint32_t)((uint64_t)ts.tv_sec * 1000000u + (uint64_t)ts.tv_nsec / 1000u);
}

static int64_t now_us(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000 + ts.tv_nsec / 1000;
}

static uint32_t parse_id(const char *s, uint32_t def)
{
    char *end;
    unsigned long v;
    if (!s)
        return def;
    v = strtoul(s, &end, 0);
    return (*s && !*end) ? (uint32_t)v : def;
}

int main(int argc, char **argv)
{
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "-h") == 0 || strcmp(argv[i], "--help") == 0) {
            printf("Usage: %s [ifname] [cmd_id] [res_id]\n\n"
                   "Arguments:\n"
                   "  ifname       SocketCAN interface (default: vcan0)\n"
                   "  cmd_id       CAN id of master commands (default: 0x7E0, hex with 0x)\n"
                   "  res_id       CAN id of server responses (default: 0x7E1, hex with 0x)\n\n"
                   "Options:\n"
                   "  -h, --help   show this help\n", argv[0]);
            return 0;
        }
    }
    const char *ifname = argc > 1 ? argv[1] : "vcan0";
    uint32_t cmd_id = parse_id(argc > 2 ? argv[2] : NULL, 0x7E0);
    uint32_t res_id = parse_id(argc > 3 ? argv[3] : NULL, 0x7E1);
    double c_sine = 0.0, c_square = 0.0, c_saw = 0.0;
    uint32_t tick = 0;
    int64_t next;

    /* Defaults (XCP_CAL variables cannot carry initialisers). */
    sine_amplitude = sine_frequency = 1.0f;
    square_amplitude = square_frequency = 1.0f;
    sawtooth_amplitude = sawtooth_frequency = 1.0f;
    sine_phase = square_phase = sawtooth_phase = 0.0f;
    counter_u8 = 0;
    counter_u16 = 0;

    switch (demo_transport_init(ifname, cmd_id, res_id, DEMO_XCP_PORT)) {
    case 0:
        break;
    case -1:
        perror(ifname);
        return 1;
    default:
        perror("XCP on Ethernet");
        return 1;
    }
    xcp_set_events(events, 1);
    printf("xcp_demo_c on %s  cmd 0x%X  res 0x%X  and 0.0.0.0:%u TCP/UDP\n",
           ifname, cmd_id, res_id, DEMO_XCP_PORT);
    fflush(stdout);
    next = now_us() + 10000;
    for (;;) {
        int64_t wait = next - now_us();
        if (wait > 0) {
            demo_transport_poll((int)((wait + 999) / 1000));
            continue;
        }
        next += 10000;

        sig_sine = sine_amplitude * demo_sine(demo_lagged(c_sine, sine_phase));
        sig_square = square_amplitude * demo_square(demo_lagged(c_square, square_phase));
        sig_sawtooth = sawtooth_amplitude * demo_sawtooth(demo_lagged(c_saw, sawtooth_phase));
        counter_u8_value = counter_u8;
        counter_u16_value = counter_u16;
        XCP_EVENT("10ms");

        c_sine = demo_advance(c_sine, sine_frequency);
        c_square = demo_advance(c_square, square_frequency);
        c_saw = demo_advance(c_saw, sawtooth_frequency);
        tick++;
        if (tick % U8_TICKS == 0)
            counter_u8 = (uint8_t)(counter_u8 + 1u);
        if (tick % U16_TICKS == 0)
            counter_u16 = (uint16_t)(counter_u16 + 1u);
        demo_transport_poll(0);
    }
}
