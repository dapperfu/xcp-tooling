/* xcp_socketcan.c - XCP on CAN via Linux SocketCAN.
 *
 * One XCP packet per classic CAN frame (MAX_CTO = MAX_DTO = 8). Default IDs
 * are documented in CONTRACT.md: command 0x7E0, response 0x7E1.
 * Layout matches a raw CTO/DTO with no transport header, as pyxcp's CAN
 * interface does (christoph2/pyxcp).
 */
#include "xcp.h"

#if defined(__linux__) && !defined(ARDUINO)

#ifndef _POSIX_C_SOURCE
#  define _POSIX_C_SOURCE 200809L
#endif
#include <errno.h>
#include <string.h>
#include <unistd.h>
#include <poll.h>
#include <net/if.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <linux/can.h>
#include <linux/can/raw.h>

static int can_fd = -1;
static uint32_t can_res_id;

static int can_send(void *ctx, uint8_t *pkt, uint16_t len)
{
    struct can_frame fr;
    (void)ctx;
    if (can_fd < 0)
        return -1;
    if (len > 8)
        len = 8;
    memset(&fr, 0, sizeof fr);
    fr.can_id = can_res_id;
    fr.can_dlc = (uint8_t)len;
    memcpy(fr.data, pkt, len);
    return write(can_fd, &fr, sizeof fr) == (ssize_t)sizeof fr ? 0 : -1;
}

int xcp_socketcan_init(const char *ifname, uint32_t cmd_id, uint32_t res_id)
{
    struct ifreq ifr;
    struct sockaddr_can addr;
    struct can_filter flt;
    int fd;

    if (!ifname)
        return -1;
    fd = socket(PF_CAN, SOCK_RAW, CAN_RAW);
    if (fd < 0)
        return -1;
    memset(&ifr, 0, sizeof ifr);
    strncpy(ifr.ifr_name, ifname, IFNAMSIZ - 1);
    if (ioctl(fd, SIOCGIFINDEX, &ifr) < 0) {
        close(fd);
        return -1;
    }
    memset(&addr, 0, sizeof addr);
    addr.can_family = AF_CAN;
    addr.can_ifindex = ifr.ifr_ifindex;
    if (bind(fd, (struct sockaddr *)&addr, sizeof addr) < 0) {
        close(fd);
        return -1;
    }
    flt.can_id = cmd_id;
    flt.can_mask = CAN_SFF_MASK;
    setsockopt(fd, SOL_CAN_RAW, CAN_RAW_FILTER, &flt, sizeof flt);

    can_res_id = res_id;
    if (can_fd >= 0)
        close(can_fd);
    can_fd = fd;
    xcp_init(can_send, 0);
    return 0;
}

int xcp_socketcan_poll(int timeout_ms)
{
    struct pollfd p;
    struct can_frame fr;
    ssize_t n;

    if (can_fd < 0)
        return -1;
    p.fd = can_fd;
    p.events = POLLIN;
    p.revents = 0;
    if (poll(&p, 1, timeout_ms) <= 0)
        return 0;
    n = read(can_fd, &fr, sizeof fr);
    if (n < 0)
        return errno == EINTR ? 0 : -1;
    if (n >= (ssize_t)CAN_MTU && fr.can_dlc > 0)
        xcp_command(fr.data, fr.can_dlc);
    return 0;
}

void xcp_socketcan_close(void)
{
    if (can_fd >= 0)
        close(can_fd);
    can_fd = -1;
}

#else

int xcp_socketcan_init(const char *ifname, uint32_t cmd_id, uint32_t res_id)
{
    (void)ifname;
    (void)cmd_id;
    (void)res_id;
    return -1;
}
int xcp_socketcan_poll(int timeout_ms)
{
    (void)timeout_ms;
    return -1;
}
void xcp_socketcan_close(void) {}

#endif
