/* SocketCAN demo. Build with XCP_MAX_CTO=8 and XCP_MAX_DTO=8.
 *   sudo ip link add dev vcan0 type vcan && sudo ip link set up vcan0
 *   ./xcp_demo_can vcan0
 * Master uses command id 0x7E0 and response id 0x7E1.
 */
#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include "xcp.h"

volatile uint32_t XCP_MEAS(demo_counter, "10ms");
volatile uint8_t XCP_CAL(demo_enable);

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

int main(int argc, char **argv)
{
    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "-h") == 0 || strcmp(argv[i], "--help") == 0) {
            printf("Usage: %s [ifname]\n\nArguments:\n  ifname       SocketCAN interface (default: vcan0)\n\nOptions:\n  -h, --help   show this help\n", argv[0]);
            return 0;
        }
    }
    const char *ifname = argc > 1 ? argv[1] : "vcan0";
    int64_t next;

    demo_enable = 1;
    if (xcp_socketcan_init(ifname, 0x7E0, 0x7E1) != 0) {
        perror("xcp_socketcan_init");
        return 1;
    }
    xcp_set_events(events, 1);
    printf("xcp_demo_can on %s  cmd 0x7E0  res 0x7E1  counter @ %p\n",
           ifname, (void *)&demo_counter);
    fflush(stdout);
    next = now_us() + 10000;
    for (;;) {
        int64_t wait = next - now_us();
        if (wait > 0) {
            xcp_socketcan_poll((int)((wait + 999) / 1000));
            continue;
        }
        next += 10000;
        if (demo_enable)
            demo_counter++;
        XCP_EVENT("10ms");
        xcp_socketcan_poll(0);
    }
}
