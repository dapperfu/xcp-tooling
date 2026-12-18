/* xcp.h - single include for the XCP server (slave).
 *
 *   static uint32_t XCP_MEAS(counter, "10ms");
 *   static float    XCP_CAL(gain);
 *   XCP_BEGIN(Serial);   or XCP_BEGIN_TCP(5555);  or xcp_socketcan_init(...)
 *   XCP_POLL();
 *   XCP_EVENT("10ms");
 *
 * Command codes match the public pyxcp constants (christoph2/pyxcp).
 * Protocol: CAL + dynamic DAQ, standard communication model.
 */
#ifndef XCP_H
#define XCP_H

#include <stdint.h>
#include <stddef.h>
#include "xcp_config.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ---- core ------------------------------------------------------------- */

/* Transport send callback. `pkt` is one XCP packet (no transport header);
 * the XCP_TL_HEADROOM bytes in front of it are writable so a header can be
 * prepended in place. Return 0 on success. */
typedef int (*xcp_send_fn)(void *ctx, uint8_t *pkt, uint16_t len);

typedef struct {
    const char *name;   /* shown by the master, may be NULL */
    uint8_t cycle;      /* cycle time in `unit`, 0 = sporadic */
    uint8_t unit;       /* ASAM unit code, 6 = 1 ms */
} xcp_event_desc_t;

void xcp_init(xcp_send_fn send, void *ctx);
/* Optional: describe event channels for GET_DAQ_EVENT_INFO.
 * Overrides the channels built from XCP_MEAS event names. */
void xcp_set_events(const xcp_event_desc_t *events, uint8_t count);
/* Bind the xcp_symbols linker section. Called from xcp_init. */
void xcp_symbols_bind(void);
/* Event channel for a name recorded by XCP_MEAS, or 0 if unknown. */
uint16_t xcp_event_by_name(const char *name);
/* Number of XCP_MEAS / XCP_CAL records linked into this image. */
uint16_t xcp_symbol_count(void);
/* Feed one complete command packet (CTO) received from the master. */
void xcp_command(const uint8_t *pkt, uint16_t len);
/* Sample and transmit all running DAQ lists bound to this event channel. */
void xcp_event(uint16_t event);
/* Transport lost the master: stop DAQ, drop the session. */
void xcp_disconnect(void);
uint8_t xcp_is_connected(void);
uint8_t xcp_daq_running(void);

/* ---- port hooks (implemented by the Arduino/POSIX/FreeRTOS ports) ------ */
#if XCP_ENABLE_TIMESTAMP
uint32_t xcp_port_timestamp(void);
#endif
#if XCP_ENABLE_LOCK
void xcp_port_lock(void);
void xcp_port_unlock(void);
#endif

/* ---- stream/Ethernet framing: [LEN u16 LE][CTR u16 LE][packet] ---------
 * Used by XCP on TCP, UDP and (as HEADER_LEN_CTR_WORD, no checksum) SxI. */

/* Write the header in front of pkt, return pointer to frame start
 * (pkt - 4); the frame is len + 4 bytes. */
uint8_t *xcp_frame(uint8_t *pkt, uint16_t len, uint16_t *ctr);

typedef struct {
    uint8_t buf[XCP_MAX_CTO];
    uint8_t hdr[4];
    uint16_t len;   /* payload length of frame in progress */
    uint16_t pos;   /* bytes received so far, including header */
} xcp_deframer_t;

void xcp_deframer_reset(xcp_deframer_t *d);
/* Feed raw bytes; every complete frame is passed to xcp_command(). */
void xcp_deframer_feed(xcp_deframer_t *d, const uint8_t *data, size_t n);
/* Non-zero while a partial frame is buffered (for serial idle resync). */
uint8_t xcp_deframer_busy(const xcp_deframer_t *d);

/* ---- CAN transport glue (bring your own driver) ------------------------
 * Requires XCP_MAX_CTO == 8 and XCP_MAX_DTO == 8 for classic CAN. */
typedef int (*xcp_can_tx_fn)(void *ctx, uint32_t id, const uint8_t *data, uint8_t dlc);
void xcp_can_init(xcp_can_tx_fn tx, void *ctx, uint32_t tx_id);
/* Call with every frame received on the XCP master->slave identifier. */
void xcp_can_rx(const uint8_t *data, uint8_t dlc);

/* Linux SocketCAN slave. cmd_id is master->slave, res_id is slave->master.
 * Replaces the current transport (calls xcp_init). Poll from the main loop. */
int xcp_socketcan_init(const char *ifname, uint32_t cmd_id, uint32_t res_id);
int xcp_socketcan_poll(int timeout_ms);
void xcp_socketcan_close(void);

/* ---- POSIX TCP+UDP transport (hosts) ------------------------------------ */
#if (defined(__unix__) || defined(__APPLE__)) && !defined(ARDUINO)
int xcp_posix_init(uint16_t port);       /* calls xcp_init(); 0 on success */
int xcp_posix_poll(int timeout_ms);      /* service sockets; <0 on fatal error */
void xcp_posix_close(void);
#define XCP_BEGIN_TCP(port) xcp_posix_init((uint16_t)(port))
#define XCP_POLL() xcp_posix_poll(0)
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

/* Annotations. The type stays outside the macro:
 *   static uint32_t XCP_MEAS(counter, "10ms");
 *   static float XCP_CAL(gain);
 * Both keep the object and emit an xcp_symbol_t into section xcp_symbols. */
#define XCP_SYM_MEAS 1
#define XCP_SYM_CAL  2

typedef struct {
    const char *name;
    const char *event;
    uint8_t kind;
    uint8_t type_tag;
    uint16_t size;
    const void *addr;
} xcp_symbol_t;

#define XCP_SYMBOL(name, event_name, sym_kind) \
    name; \
    static const xcp_symbol_t xcp_sym_##name \
        __attribute__((used, section("xcp_symbols"))) = { \
            #name, event_name, (uint8_t)(sym_kind), 0, \
            (uint16_t)sizeof(name), (const void *)&(name) \
        }

#define XCP_MEAS(name, event_name) XCP_SYMBOL(name, event_name, XCP_SYM_MEAS)
#define XCP_CAL(name) XCP_SYMBOL(name, "", XCP_SYM_CAL)
#define XCP_EVENT(name) xcp_event(xcp_event_by_name(name))

/* ---- Arduino wrapper ----------------------------------------------------- */
#if defined(__cplusplus) && defined(ARDUINO)
#include <Arduino.h>
#include <Udp.h>

class XcpClass {
public:
    /* XCP on SxI over any Stream: Serial, SoftwareSerial, or a connected
     * TCP Client (WiFiClient / EthernetClient). */
    void begin(Stream &stream);
    /* XCP on UDP over any Arduino UDP (WiFiUDP / EthernetUDP). */
    void begin(UDP &udp, uint16_t port = 5555);
    /* Call from loop(): processes commands from the master. */
    void loop();
    /* Call at each measurement raster (loop, timer tick, task). */
    void event(uint16_t channel = 0) { xcp_event(channel); }
    bool connected() { return xcp_is_connected() != 0; }

    /* internal */
    int _send(uint8_t *pkt, uint16_t len);
private:
    Stream *_stream = nullptr;
    UDP *_udp = nullptr;
    IPAddress _peer;
    uint16_t _peerPort = 0;
    uint16_t _ctr = 0;
    uint32_t _lastRx = 0;
    xcp_deframer_t _rx;
};

extern XcpClass XCP;
#define XCP_BEGIN(stream) XCP.begin(stream)
#ifndef XCP_POLL
#define XCP_POLL() XCP.loop()
#endif
#endif

#endif /* XCP_H */
