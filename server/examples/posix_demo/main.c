/* XCP demo ECU for Linux/macOS: TCP + UDP on port 5555 (or argv[1]).
 *
 * Measurement:  demo_counter (uint32), demo_sine (float)
 * Calibration:  demo_gain (float), demo_enable (uint8)
 * Events:       0 = 10 ms, 1 = 100 ms
 */
#define _POSIX_C_SOURCE 200809L
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <time.h>
#include "xcp.h"

volatile uint32_t XCP_MEAS(demo_counter, "10ms");
volatile float XCP_MEAS(demo_sine, "10ms");
volatile float XCP_CAL(demo_gain);
volatile uint8_t XCP_CAL(demo_enable);

extern char __executable_start[], etext[], end[];

int demo_mem_ok(const void *p, unsigned long len, int write)
{
    const char *a = (const char *)p;
    const char *lo = write ? etext : __executable_start;
    return a >= lo && a <= end && len <= (unsigned long)(end - a);
}

static const xcp_event_desc_t events[] = {
    { "10ms", 10, 6 },
    { "100ms", 100, 6 },
};

static int64_t now_us(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000 + ts.tv_nsec / 1000;
}

int main(int argc, char **argv)
{
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "-h") == 0 || strcmp(argv[i], "--help") == 0) {
            printf("Usage: %s [port]\n\nArguments:\n  port         TCP/UDP port to listen on (default: 5555)\n\nOptions:\n  -h, --help   show this help\n", argv[0]);
            return 0;
        }
    }
    uint16_t port = (uint16_t)(argc > 1 ? atoi(argv[1]) : 5555);
    int64_t next;
    uint32_t tick = 0;

    demo_gain = 1.0f;
    demo_enable = 1;
    if (xcp_posix_init(port) != 0) {
        perror("xcp_posix_init");
        return 1;
    }
    xcp_set_events(events, 2);
    printf("xcp_demo listening on TCP+UDP port %u\n", port);
    printf("  demo_counter @ %p\n  demo_sine    @ %p\n  demo_gain    @ %p\n  demo_enable  @ %p\n",
           (void *)&demo_counter, (void *)&demo_sine, (void *)&demo_gain, (void *)&demo_enable);
    fflush(stdout);

    next = now_us() + 10000;
    for (;;) {
        int64_t wait = next - now_us();
        if (wait > 0) {
            if (xcp_posix_poll((int)((wait + 999) / 1000)) < 0)
                return 1;
            continue;
        }
        next += 10000;
        tick++;
        if (demo_enable) {
            demo_counter++;
            demo_sine = demo_gain * sinf(6.2831853f * (float)(tick % 100) / 100.0f);
        }
        XCP_EVENT("10ms");
        if (tick % 10 == 0)
            XCP_EVENT("100ms");
        xcp_posix_poll(0);
    }
}
