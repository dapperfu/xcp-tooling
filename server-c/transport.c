/* transport.c - SocketCAN plus XCP on Ethernet (TCP and UDP) for one XCP
 * core. The reference core has one send hook, so this file owns every
 * socket and routes the core's packets to the transport holding the
 * session. A CONNECT on any transport takes the session over; commands
 * from the other transports are ignored until they CONNECT.
 * Mirrors the Via wrapper in server-rust/src/main.rs.
 */
#define _DEFAULT_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <string.h>
#include <unistd.h>
#include <arpa/inet.h>
#include <net/if.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <linux/can.h>
#include <linux/can/raw.h>

#include "xcp.h"
#include "transport.h"

#ifndef MSG_NOSIGNAL
#  define MSG_NOSIGNAL 0
#endif

enum link { LINK_NONE, LINK_CAN, LINK_TCP, LINK_UDP };

static int can_fd = -1, udp_fd = -1, lst_fd = -1, tcp_fd = -1;
static uint32_t can_res_id;
static enum link owner = LINK_NONE;
static struct sockaddr_in udp_peer;
static uint16_t tx_ctr;
/* TCP deframer ([LEN u16 LE][CTR u16 LE][packet]); the core's own one
 * calls xcp_command() directly, which would bypass dispatch(). */
static struct {
    uint8_t hdr[4], buf[XCP_MAX_CTO];
    uint16_t len, pos;
} tcp_rx;
static enum link rx_link;  /* transport of the command being handled */

static int send_can(const uint8_t *pkt, uint16_t len)
{
    struct can_frame fr;
    if (len > 8)
        len = 8;
    memset(&fr, 0, sizeof fr);
    fr.can_id = can_res_id;
    fr.can_dlc = (uint8_t)len;
    memcpy(fr.data, pkt, len);
    return write(can_fd, &fr, sizeof fr) == (ssize_t)sizeof fr ? 0 : -1;
}

static int send_tcp(const uint8_t *f, size_t n)
{
    while (n) {
        ssize_t w = send(tcp_fd, f, n, MSG_NOSIGNAL);
        if (w < 0) {
            if (errno == EINTR)
                continue;
            if (errno == EAGAIN || errno == EWOULDBLOCK) {
                struct pollfd p = { tcp_fd, POLLOUT, 0 };
                if (poll(&p, 1, 100) <= 0)
                    return -1;          /* master not reading: drop */
                continue;
            }
            return -1;
        }
        f += w;
        n -= (size_t)w;
    }
    return 0;
}

/* The core's send hook; pkt has XCP_TL_HEADROOM bytes in front of it. */
static int mux_send(void *ctx, uint8_t *pkt, uint16_t len)
{
    uint8_t *f;
    (void)ctx;
    switch (owner) {
    case LINK_CAN:
        return send_can(pkt, len);
    case LINK_TCP:
        if (tcp_fd < 0)
            return -1;
        f = xcp_frame(pkt, len, &tx_ctr);
        return send_tcp(f, (size_t)len + XCP_TL_HEADROOM);
    case LINK_UDP:
        f = xcp_frame(pkt, len, &tx_ctr);
        return sendto(udp_fd, f, (size_t)len + XCP_TL_HEADROOM, 0,
                      (struct sockaddr *)&udp_peer, sizeof udp_peer) < 0 ? -1 : 0;
    default:
        return -1;
    }
}

/* Hand a command from rx_link to the core, moving the session on CONNECT. */
static void dispatch(const uint8_t *pkt, uint16_t len)
{
    if (len == 0)
        return;
    if (pkt[0] == 0xFF && owner != rx_link) {
        if (owner != LINK_NONE)
            xcp_disconnect();
        owner = rx_link;
        tx_ctr = 0;
    }
    if (owner == rx_link)
        xcp_command(pkt, len);
}

static void dispatch(const uint8_t *pkt, uint16_t len);

static void demo_tcp_feed(const uint8_t *data, size_t n)
{
    while (n--) {
        uint8_t b = *data++;
        if (tcp_rx.pos < 4) {
            tcp_rx.hdr[tcp_rx.pos++] = b;
            if (tcp_rx.pos == 4) {
                tcp_rx.len = (uint16_t)(tcp_rx.hdr[0] | (tcp_rx.hdr[1] << 8));
                if (tcp_rx.len == 0)
                    tcp_rx.pos = 0;
            }
            continue;
        }
        /* Oversized frames are swallowed so the stream stays in sync. */
        if ((uint16_t)(tcp_rx.pos - 4) < XCP_MAX_CTO)
            tcp_rx.buf[tcp_rx.pos - 4] = b;
        tcp_rx.pos++;
        if ((uint16_t)(tcp_rx.pos - 4) == tcp_rx.len) {
            uint16_t len = tcp_rx.len;
            tcp_rx.pos = 0;
            if (len <= XCP_MAX_CTO)
                dispatch(tcp_rx.buf, len);
        }
    }
}

static void tcp_drop(void)
{
    if (tcp_fd >= 0)
        close(tcp_fd);
    tcp_fd = -1;
    if (owner == LINK_TCP) {
        owner = LINK_NONE;
        xcp_disconnect();
    }
}

static int can_open(const char *ifname, uint32_t cmd_id)
{
    struct ifreq ifr;
    struct sockaddr_can addr;
    struct can_filter flt;
    int fd = socket(PF_CAN, SOCK_RAW, CAN_RAW);
    if (fd < 0)
        return -1;
    memset(&ifr, 0, sizeof ifr);
    strncpy(ifr.ifr_name, ifname, IFNAMSIZ - 1);
    memset(&addr, 0, sizeof addr);
    addr.can_family = AF_CAN;
    if (ioctl(fd, SIOCGIFINDEX, &ifr) < 0)
        goto fail;
    addr.can_ifindex = ifr.ifr_ifindex;
    if (bind(fd, (struct sockaddr *)&addr, sizeof addr) < 0)
        goto fail;
    flt.can_id = cmd_id;
    flt.can_mask = CAN_SFF_MASK;
    setsockopt(fd, SOL_CAN_RAW, CAN_RAW_FILTER, &flt, sizeof flt);
    return fd;
fail:
    close(fd);
    return -1;
}

static int eth_open(uint16_t port)
{
    struct sockaddr_in a;
    int one = 1;
    memset(&a, 0, sizeof a);
    a.sin_family = AF_INET;
    a.sin_addr.s_addr = htonl(INADDR_ANY);
    a.sin_port = htons(port);
    udp_fd = socket(AF_INET, SOCK_DGRAM, 0);
    lst_fd = socket(AF_INET, SOCK_STREAM, 0);
    if (udp_fd < 0 || lst_fd < 0)
        return -1;
    setsockopt(udp_fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    setsockopt(lst_fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    if (bind(udp_fd, (struct sockaddr *)&a, sizeof a) < 0)
        return -1;
    if (bind(lst_fd, (struct sockaddr *)&a, sizeof a) < 0 || listen(lst_fd, 1) < 0)
        return -1;
    return 0;
}

int demo_transport_init(const char *ifname, uint32_t cmd_id, uint32_t res_id, uint16_t port)
{
    can_fd = can_open(ifname, cmd_id);
    if (can_fd < 0)
        return -1;
    can_res_id = res_id;
    if (eth_open(port) < 0)
        return -2;
    memset(&tcp_rx, 0, sizeof tcp_rx);
    xcp_init(mux_send, 0);
    return 0;
}

static void poll_udp(void)
{
    uint8_t buf[XCP_MAX_CTO + XCP_TL_HEADROOM + 64];
    struct sockaddr_in from;
    socklen_t fl = sizeof from;
    ssize_t r = recvfrom(udp_fd, buf, sizeof buf, 0, (struct sockaddr *)&from, &fl);
    ssize_t off = 0;
    while (r - off >= XCP_TL_HEADROOM) {
        uint16_t len = (uint16_t)(buf[off] | (buf[off + 1] << 8));
        const uint8_t *pkt = buf + off + XCP_TL_HEADROOM;
        if (len == 0 || len > XCP_MAX_CTO || off + XCP_TL_HEADROOM + len > r)
            break;
        /* Only CONNECT may move the session to a new UDP peer. */
        if (owner == LINK_UDP && memcmp(&from, &udp_peer, sizeof from) != 0 && pkt[0] != 0xFF)
            break;
        if (pkt[0] == 0xFF)
            udp_peer = from;
        rx_link = LINK_UDP;
        dispatch(pkt, len);
        off += XCP_TL_HEADROOM + len;
    }
}

int demo_transport_poll(int timeout_ms)
{
    struct pollfd p[4];
    int n = 3, rc;

    p[0].fd = can_fd; p[1].fd = udp_fd; p[2].fd = lst_fd;
    p[3].fd = tcp_fd;
    if (tcp_fd >= 0)
        n = 4;
    for (int i = 0; i < 4; i++) {
        p[i].events = POLLIN;
        p[i].revents = 0;
    }
    rc = poll(p, (nfds_t)n, timeout_ms);
    if (rc < 0)
        return errno == EINTR ? 0 : -1;
    if (rc == 0)
        return 0;

    if (p[0].revents & POLLIN) {
        struct can_frame fr;
        ssize_t r = read(can_fd, &fr, sizeof fr);
        if (r >= (ssize_t)CAN_MTU && fr.can_dlc > 0) {
            rx_link = LINK_CAN;
            dispatch(fr.data, fr.can_dlc);
        }
    }
    if (p[1].revents & POLLIN)
        poll_udp();
    if (p[2].revents & POLLIN) {
        int fd = accept(lst_fd, 0, 0);
        if (fd >= 0) {
            int one = 1;
            tcp_drop();                 /* newest master wins */
            tcp_fd = fd;
            fcntl(fd, F_SETFL, fcntl(fd, F_GETFL, 0) | O_NONBLOCK);
            setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
            memset(&tcp_rx, 0, sizeof tcp_rx);
        }
    }
    if (n == 4 && (p[3].revents & (POLLIN | POLLHUP | POLLERR))) {
        uint8_t buf[512];
        ssize_t r = recv(tcp_fd, buf, sizeof buf, 0);
        if (r > 0) {
            rx_link = LINK_TCP;
            demo_tcp_feed(buf, (size_t)r);
        } else if (r == 0 || (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR)) {
            tcp_drop();
        }
    }
    return 0;
}
