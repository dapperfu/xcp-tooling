/* xcp_core.c - XCP protocol layer (slave): CAL + dynamic DAQ.
 *
 * Portable C99, no heap, no OS. Multi-byte protocol fields use the
 * target's native byte order (announced in CONNECT), as XCP specifies.
 *
 * Command numbers and ERR_CMD_UNKNOWN (0x20) match the public pyxcp
 * constants: https://github.com/christoph2/pyxcp (pyxcp command / error codes).
 */
#include <string.h>
#include "xcp.h"

#if XCP_MAX_CTO < 8 || XCP_MAX_CTO > 255
#  error "XCP_MAX_CTO must be 8..255"
#endif
#if XCP_MAX_DTO < 8 || XCP_MAX_DTO > 65535
#  error "XCP_MAX_DTO must be 8..65535"
#endif
#if XCP_MAX_ODT > 252
#  error "XCP_MAX_ODT must be <= 252 (absolute ODT number is the PID)"
#endif

/* ---- command codes ------------------------------------------------------ */
#define CC_CONNECT                 0xFF
#define CC_DISCONNECT              0xFE
#define CC_GET_STATUS              0xFD
#define CC_SYNCH                   0xFC
#define CC_GET_COMM_MODE_INFO      0xFB
#define CC_GET_ID                  0xFA
#define CC_SET_MTA                 0xF6
#define CC_UPLOAD                  0xF5
#define CC_SHORT_UPLOAD            0xF4
#define CC_BUILD_CHECKSUM          0xF3
#define CC_DOWNLOAD                0xF0
#define CC_SHORT_DOWNLOAD          0xED
#define CC_SET_CAL_PAGE            0xEB
#define CC_GET_CAL_PAGE            0xEA
#define CC_SET_DAQ_PTR             0xE2
#define CC_WRITE_DAQ               0xE1
#define CC_SET_DAQ_LIST_MODE       0xE0
#define CC_GET_DAQ_LIST_MODE       0xDF
#define CC_START_STOP_DAQ_LIST     0xDE
#define CC_START_STOP_SYNCH        0xDD
#define CC_GET_DAQ_CLOCK           0xDC
#define CC_GET_DAQ_PROCESSOR_INFO  0xDA
#define CC_GET_DAQ_RESOLUTION_INFO 0xD9
#define CC_GET_DAQ_EVENT_INFO      0xD7
#define CC_FREE_DAQ                0xD6
#define CC_ALLOC_DAQ               0xD5
#define CC_ALLOC_ODT               0xD4
#define CC_ALLOC_ODT_ENTRY         0xD3
/* The rest of the standard command set (ASAM MCD-1 XCP, same numbers as
 * pyxcp's Command enum). These are recognized even when this slave does not
 * offer the resource, so a master can tell "not available" from "unknown". */
#define CC_SET_REQUEST             0xF9
#define CC_GET_SEED                0xF8
#define CC_UNLOCK                  0xF7
#define CC_TRANSPORT_LAYER_CMD     0xF2
#define CC_USER_CMD                0xF1
#define CC_DOWNLOAD_NEXT           0xEF
#define CC_DOWNLOAD_MAX            0xEE
#define CC_MODIFY_BITS             0xEC
#define CC_GET_PAG_PROCESSOR_INFO  0xE9
#define CC_GET_SEGMENT_INFO        0xE8
#define CC_GET_PAGE_INFO           0xE7
#define CC_SET_SEGMENT_MODE        0xE6
#define CC_GET_SEGMENT_MODE        0xE5
#define CC_COPY_CAL_PAGE           0xE4
#define CC_CLEAR_DAQ_LIST          0xE3
#define CC_READ_DAQ                0xDB
#define CC_GET_DAQ_LIST_INFO       0xD8
#define CC_PROGRAM_START           0xD2
#define CC_PROGRAM_VERIFY          0xC8
#define CC_WRITE_DAQ_MULTIPLE      0xC7
#define CC_TIME_CORRELATION_PROPERTIES 0xC6

#define PID_RES 0xFF
#define PID_ERR 0xFE

#define ERR_CMD_SYNCH        0x00
#define ERR_CMD_UNKNOWN      0x20
#define ERR_CMD_SYNTAX       0x21
#define ERR_OUT_OF_RANGE     0x22
#define ERR_WRITE_PROTECTED  0x23
#define ERR_ACCESS_DENIED    0x24
#define ERR_MODE_NOT_VALID   0x27
#define ERR_SEQUENCE         0x29
#define ERR_DAQ_CONFIG       0x2A
#define ERR_MEMORY_OVERFLOW  0x30
#define ERR_PAGE_NOT_VALID   0x26
#define ERR_RESOURCE_TEMPORARY_NOT_ACCESSIBLE 0x33

/* DAQ list mode bits (SET/GET_DAQ_LIST_MODE) */
#define DAQ_MODE_SELECTED   0x01
#define DAQ_MODE_DIRECTION  0x02
#define DAQ_MODE_TIMESTAMP  0x10
#define DAQ_MODE_PID_OFF    0x20
#define DAQ_MODE_RUNNING    0x40

#define RESOURCE_CAL_PAG 0x01
#define RESOURCE_DAQ     0x04

#define TS_SIZE (XCP_ENABLE_TIMESTAMP ? 4 : 0)

#if (XCP_MAX_DTO - 1 - TS_SIZE) > 255
#  define MAX_ENTRY_SIZE 255
#else
#  define MAX_ENTRY_SIZE (XCP_MAX_DTO - 1 - TS_SIZE)
#endif

#if XCP_ENABLE_LOCK
#  define LOCK()   xcp_port_lock()
#  define UNLOCK() xcp_port_unlock()
#else
#  define LOCK()   ((void)0)
#  define UNLOCK() ((void)0)
#endif

/* ---- DAQ pool ------------------------------------------------------------ */
typedef struct {
    uint8_t *ptr;
    uint8_t size;
} entry_t;

typedef struct {
    uint16_t first_entry;
    uint8_t n_entries;
} odt_t;

typedef struct {
    uint16_t event;
    uint8_t first_odt;
    uint8_t n_odt;
    uint8_t mode;       /* DAQ_MODE_* */
    uint8_t prescaler;
    uint8_t ps_count;
} daq_t;

static struct {
    xcp_send_fn send;
    void *send_ctx;
    const xcp_event_desc_t *events;
    uint8_t n_events;

    uint8_t connected;
    uint8_t session;        /* SET_REQUEST bits reported by GET_STATUS */
    uint8_t running;        /* number of running DAQ lists */
    uint8_t *mta;

    uint16_t n_daq;
    uint16_t n_odt;
    uint16_t n_entry;
    uint16_t wr_entry;      /* SET_DAQ_PTR cursor */
    uint16_t wr_end;

    daq_t daq[XCP_MAX_DAQ];
    odt_t odt[XCP_MAX_ODT];
    entry_t entry[XCP_MAX_ODT_ENTRY];

    uint8_t cto[XCP_TL_HEADROOM + XCP_MAX_CTO];
    uint8_t dto[XCP_TL_HEADROOM + XCP_MAX_DTO];
} x;

static const char station_id[] = XCP_STATION_ID;

/* ---- helpers --------------------------------------------------------------- */
static uint16_t get16(const uint8_t *p) { uint16_t v; memcpy(&v, p, 2); return v; }
static uint32_t get32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static void put16(uint8_t *p, uint16_t v) { memcpy(p, &v, 2); }
static void put32(uint8_t *p, uint32_t v) { memcpy(p, &v, 4); }

static uint8_t big_endian(void)
{
    const uint16_t one = 1;
    return *(const uint8_t *)&one == 0;
}

static void daq_free(void)
{
    x.running = 0;
    x.n_daq = 0;
    x.n_odt = 0;
    x.n_entry = 0;
    x.wr_entry = 0;
    x.wr_end = 0;
}

static void daq_stop_all(void)
{
    uint16_t i;
    for (i = 0; i < x.n_daq; i++)
        x.daq[i].mode &= (uint8_t)~(DAQ_MODE_RUNNING | DAQ_MODE_SELECTED);
    x.running = 0;
}

/* A list is startable when every ODT fits into one DTO. */
static uint8_t daq_valid(const daq_t *d)
{
    uint8_t o;
    for (o = 0; o < d->n_odt; o++) {
        const odt_t *odt = &x.odt[d->first_odt + o];
        uint16_t len = 1, e;
        if (o == 0 && (d->mode & DAQ_MODE_TIMESTAMP))
            len += TS_SIZE;
        for (e = 0; e < odt->n_entries; e++)
            len += x.entry[odt->first_entry + e].size;
        if (len > XCP_MAX_DTO)
            return 0;
    }
    return 1;
}

static void daq_start(daq_t *d)
{
    if (!(d->mode & DAQ_MODE_RUNNING)) {
        d->mode |= DAQ_MODE_RUNNING;
        d->ps_count = 0;
        x.running++;
    }
}

static void daq_stop(daq_t *d)
{
    if (d->mode & DAQ_MODE_RUNNING) {
        d->mode &= (uint8_t)~DAQ_MODE_RUNNING;
        x.running--;
    }
}

/* ---- public API ------------------------------------------------------------ */
void xcp_init(xcp_send_fn send, void *ctx)
{
    memset(&x, 0, sizeof x);
    x.send = send;
    x.send_ctx = ctx;
    xcp_symbols_bind();
}

uint16_t xcp_event_by_name(const char *name)
{
    uint8_t i;
    if (!name || !x.events)
        return 0;
    for (i = 0; i < x.n_events; i++) {
        if (x.events[i].name && strcmp(x.events[i].name, name) == 0)
            return i;
    }
    return 0;
}

void xcp_set_events(const xcp_event_desc_t *events, uint8_t count)
{
    x.events = events;
    x.n_events = count;
}

uint8_t xcp_is_connected(void) { return x.connected; }
uint8_t xcp_daq_running(void) { return x.running; }

void xcp_disconnect(void)
{
    LOCK();
    daq_stop_all();
    x.connected = 0;
    UNLOCK();
}

void xcp_event(uint16_t event)
{
    uint16_t i;
#if XCP_ENABLE_TIMESTAMP
    uint32_t ts;
#endif
    if (!x.running)
        return;
    LOCK();
#if XCP_ENABLE_TIMESTAMP
    ts = xcp_port_timestamp();
#endif
    for (i = 0; i < x.n_daq; i++) {
        daq_t *d = &x.daq[i];
        uint8_t o;
        if (!(d->mode & DAQ_MODE_RUNNING) || d->event != event)
            continue;
        if (++d->ps_count < d->prescaler)
            continue;
        d->ps_count = 0;
        for (o = 0; o < d->n_odt; o++) {
            const odt_t *odt = &x.odt[d->first_odt + o];
            uint8_t *pkt = x.dto + XCP_TL_HEADROOM;
            uint8_t *p = pkt;
            uint16_t e;
            *p++ = (uint8_t)(d->first_odt + o);
#if XCP_ENABLE_TIMESTAMP
            if (o == 0 && (d->mode & DAQ_MODE_TIMESTAMP)) {
                put32(p, ts);
                p += 4;
            }
#endif
            for (e = 0; e < odt->n_entries; e++) {
                const entry_t *en = &x.entry[odt->first_entry + e];
                if (en->size) {
                    memcpy(p, en->ptr, en->size);
                    p += en->size;
                }
            }
            if (x.send)
                (void)x.send(x.send_ctx, pkt, (uint16_t)(p - pkt));
        }
    }
    UNLOCK();
}

#define NEED(n) do { if (len < (n)) { err = ERR_CMD_SYNTAX; goto done; } } while (0)
#define FAIL(e) do { err = (e); goto done; } while (0)

void xcp_command(const uint8_t *c, uint16_t len)
{
    uint8_t *r = x.cto + XCP_TL_HEADROOM;
    uint16_t rl = 1;
    uint8_t err = 0xFF; /* 0xFF = no error */

    if (len == 0)
        return;

    LOCK();

    if (c[0] == CC_CONNECT) {
        NEED(2);
        daq_stop_all();
        daq_free();
        x.connected = 1;
        x.mta = 0;
        r[1] = RESOURCE_CAL_PAG | RESOURCE_DAQ;
        r[2] = big_endian();            /* bit0 byte order, AG = BYTE */
        r[3] = (uint8_t)XCP_MAX_CTO;
        put16(r + 4, (uint16_t)XCP_MAX_DTO);
        r[6] = 1;                       /* protocol layer version */
        r[7] = 1;                       /* transport layer version */
        rl = 8;
        goto done;
    }

    if (!x.connected) {
        /* Not connected: stay silent, as the standard requires. */
        UNLOCK();
        return;
    }

    switch (c[0]) {
    case CC_DISCONNECT:
        daq_stop_all();
        x.connected = 0;
        break;

    case CC_GET_STATUS:
        r[1] = (uint8_t)((x.running ? 0x40 : 0x00) | x.session);
        r[2] = 0;                       /* nothing protected */
        r[3] = 0;
        put16(r + 4, 0);
        rl = 6;
        break;

    case CC_SYNCH:
        FAIL(ERR_CMD_SYNCH);

    case CC_GET_COMM_MODE_INFO:
        memset(r + 1, 0, 7);
        r[7] = 0x10;                    /* driver version 1.0 */
        rl = 8;
        break;

    case CC_GET_ID:
        NEED(2);
        memset(r + 1, 0, 7);
        if (c[1] <= 1) {                /* 0: ASCII id, 1: A2L name w/o path */
            /* The MTA points at const data; UPLOAD only reads it. */
            x.mta = (uint8_t *)(uintptr_t)station_id;
            put32(r + 4, (uint32_t)(sizeof station_id - 1));
        }
        rl = 8;
        break;

    case CC_SET_MTA:
        NEED(8);
        x.mta = XCP_ADDR_TO_PTR(get32(c + 4), c[3]);
        break;

    case CC_UPLOAD:
        NEED(2);
        if (c[1] > XCP_MAX_CTO - 1)
            FAIL(ERR_OUT_OF_RANGE);
        if (!XCP_READ_ALLOWED(x.mta, c[1]))
            FAIL(ERR_ACCESS_DENIED);
        memcpy(r + 1, x.mta, c[1]);
        x.mta += c[1];
        rl = (uint16_t)(1 + c[1]);
        break;

    case CC_SHORT_UPLOAD:
        NEED(8);
        if (c[1] > XCP_MAX_CTO - 1)
            FAIL(ERR_OUT_OF_RANGE);
        x.mta = XCP_ADDR_TO_PTR(get32(c + 4), c[3]);
        if (!XCP_READ_ALLOWED(x.mta, c[1]))
            FAIL(ERR_ACCESS_DENIED);
        memcpy(r + 1, x.mta, c[1]);
        x.mta += c[1];
        rl = (uint16_t)(1 + c[1]);
        break;

    case CC_BUILD_CHECKSUM: {
        uint32_t n, sum = 0;
        NEED(8);
        n = get32(c + 4);
        if (!XCP_READ_ALLOWED(x.mta, n))
            FAIL(ERR_ACCESS_DENIED);
        while (n--)
            sum += *x.mta++;
        r[1] = 0x01;                    /* XCP_ADD_11 */
        r[2] = 0;
        r[3] = 0;
        put32(r + 4, sum & 0xFFu);
        rl = 8;
        break;
    }

    case CC_DOWNLOAD:
        NEED(2);
        if (c[1] > XCP_MAX_CTO - 2)
            FAIL(ERR_OUT_OF_RANGE);
        NEED((uint16_t)(2 + c[1]));
        if (!XCP_WRITE_ALLOWED(x.mta, c[1]))
            FAIL(ERR_WRITE_PROTECTED);
        memcpy(x.mta, c + 2, c[1]);
        x.mta += c[1];
        break;

    case CC_SHORT_DOWNLOAD:
        NEED(8);
        if (c[1] > XCP_MAX_CTO - 8)
            FAIL(ERR_OUT_OF_RANGE);
        NEED((uint16_t)(8 + c[1]));
        x.mta = XCP_ADDR_TO_PTR(get32(c + 4), c[3]);
        if (!XCP_WRITE_ALLOWED(x.mta, c[1]))
            FAIL(ERR_WRITE_PROTECTED);
        memcpy(x.mta, c + 8, c[1]);
        x.mta += c[1];
        break;

    case CC_SET_CAL_PAGE:               /* single page: accept segment 0 page 0 */
        NEED(4);
        if (c[2] != 0 || c[3] != 0)
            FAIL(ERR_OUT_OF_RANGE);
        break;

    case CC_GET_CAL_PAGE:
        r[1] = 0;
        r[2] = 0;
        r[3] = 0;
        rl = 4;
        break;

    /* ---- DAQ ------------------------------------------------------------ */
    case CC_FREE_DAQ:
        daq_free();
        break;

    case CC_ALLOC_DAQ: {
        uint16_t n, i;
        NEED(4);
        n = get16(c + 2);
        if (x.n_daq != 0 || x.n_odt != 0)
            FAIL(ERR_SEQUENCE);
        if (n > XCP_MAX_DAQ)
            FAIL(ERR_MEMORY_OVERFLOW);
        for (i = 0; i < n; i++) {
            memset(&x.daq[i], 0, sizeof x.daq[i]);
            x.daq[i].prescaler = 1;
        }
        x.n_daq = n;
        break;
    }

    case CC_ALLOC_ODT: {
        uint16_t d;
        uint8_t n, i;
        NEED(5);
        d = get16(c + 2);
        n = c[4];
        if (d >= x.n_daq)
            FAIL(ERR_OUT_OF_RANGE);
        if (x.daq[d].n_odt != 0 || x.n_entry != 0)
            FAIL(ERR_SEQUENCE);
        if ((uint16_t)(x.n_odt + n) > XCP_MAX_ODT)
            FAIL(ERR_MEMORY_OVERFLOW);
        x.daq[d].first_odt = (uint8_t)x.n_odt;
        x.daq[d].n_odt = n;
        for (i = 0; i < n; i++) {
            x.odt[x.n_odt + i].first_entry = 0;
            x.odt[x.n_odt + i].n_entries = 0;
        }
        x.n_odt = (uint16_t)(x.n_odt + n);
        break;
    }

    case CC_ALLOC_ODT_ENTRY: {
        uint16_t d, i;
        uint8_t n;
        odt_t *odt;
        NEED(6);
        d = get16(c + 2);
        n = c[5];
        if (d >= x.n_daq || c[4] >= x.daq[d].n_odt)
            FAIL(ERR_OUT_OF_RANGE);
        odt = &x.odt[x.daq[d].first_odt + c[4]];
        if (odt->n_entries != 0)
            FAIL(ERR_SEQUENCE);
        if ((uint32_t)x.n_entry + n > XCP_MAX_ODT_ENTRY)
            FAIL(ERR_MEMORY_OVERFLOW);
        odt->first_entry = x.n_entry;
        odt->n_entries = n;
        for (i = 0; i < n; i++) {
            x.entry[x.n_entry + i].ptr = 0;
            x.entry[x.n_entry + i].size = 0;
        }
        x.n_entry = (uint16_t)(x.n_entry + n);
        break;
    }

    case CC_SET_DAQ_PTR: {
        uint16_t d;
        const odt_t *odt;
        NEED(6);
        d = get16(c + 2);
        if (d >= x.n_daq || c[4] >= x.daq[d].n_odt)
            FAIL(ERR_OUT_OF_RANGE);
        odt = &x.odt[x.daq[d].first_odt + c[4]];
        if (c[5] >= odt->n_entries)
            FAIL(ERR_OUT_OF_RANGE);
        x.wr_entry = (uint16_t)(odt->first_entry + c[5]);
        x.wr_end = (uint16_t)(odt->first_entry + odt->n_entries);
        break;
    }

    case CC_WRITE_DAQ: {
        uint8_t *p;
        NEED(8);
        if (x.wr_entry >= x.wr_end)
            FAIL(ERR_SEQUENCE);
        if (x.running)
            FAIL(ERR_DAQ_CONFIG);
#if MAX_ENTRY_SIZE < 255
        if (c[2] > MAX_ENTRY_SIZE)
            FAIL(ERR_OUT_OF_RANGE);
#endif
        p = XCP_ADDR_TO_PTR(get32(c + 4), c[3]);
        if (!XCP_READ_ALLOWED(p, c[2]))
            FAIL(ERR_ACCESS_DENIED);
        x.entry[x.wr_entry].ptr = p;
        x.entry[x.wr_entry].size = c[2];
        x.wr_entry++;
        break;
    }

    case CC_SET_DAQ_LIST_MODE: {
        uint16_t d;
        daq_t *dq;
        NEED(8);
        d = get16(c + 2);
        if (d >= x.n_daq)
            FAIL(ERR_OUT_OF_RANGE);
        if (c[1] & (DAQ_MODE_DIRECTION | DAQ_MODE_PID_OFF))
            FAIL(ERR_MODE_NOT_VALID);   /* no STIM, PID always present */
#if !XCP_ENABLE_TIMESTAMP
        if (c[1] & DAQ_MODE_TIMESTAMP)
            FAIL(ERR_MODE_NOT_VALID);
#endif
        dq = &x.daq[d];
        if (dq->mode & DAQ_MODE_RUNNING)
            FAIL(ERR_DAQ_CONFIG);
        dq->mode = (uint8_t)((dq->mode & DAQ_MODE_SELECTED) | (c[1] & DAQ_MODE_TIMESTAMP));
        dq->event = get16(c + 4);
        dq->prescaler = c[6] ? c[6] : 1;
        break;
    }

    case CC_GET_DAQ_LIST_MODE: {
        uint16_t d;
        NEED(4);
        d = get16(c + 2);
        if (d >= x.n_daq)
            FAIL(ERR_OUT_OF_RANGE);
        r[1] = x.daq[d].mode;
        put16(r + 2, 0);
        put16(r + 4, x.daq[d].event);
        r[6] = x.daq[d].prescaler;
        r[7] = 0;
        rl = 8;
        break;
    }

    case CC_START_STOP_DAQ_LIST: {
        uint16_t d;
        daq_t *dq;
        NEED(4);
        d = get16(c + 2);
        if (d >= x.n_daq)
            FAIL(ERR_OUT_OF_RANGE);
        dq = &x.daq[d];
        if (c[1] == 0) {
            daq_stop(dq);
        } else if (c[1] == 1 || c[1] == 2) {
            if (!daq_valid(dq))
                FAIL(ERR_DAQ_CONFIG);
            if (c[1] == 1)
                daq_start(dq);
            else
                dq->mode |= DAQ_MODE_SELECTED;
        } else {
            FAIL(ERR_MODE_NOT_VALID);
        }
        r[1] = dq->first_odt;           /* FIRST_PID */
        rl = 2;
        break;
    }

    case CC_START_STOP_SYNCH: {
        uint16_t i;
        NEED(2);
        if (c[1] == 0) {
            daq_stop_all();
        } else if (c[1] == 1 || c[1] == 2) {
            for (i = 0; i < x.n_daq; i++) {
                daq_t *dq = &x.daq[i];
                if (dq->mode & DAQ_MODE_SELECTED) {
                    dq->mode &= (uint8_t)~DAQ_MODE_SELECTED;
                    if (c[1] == 1)
                        daq_start(dq);
                    else
                        daq_stop(dq);
                }
            }
        } else {
            FAIL(ERR_MODE_NOT_VALID);
        }
        break;
    }

    case CC_GET_DAQ_CLOCK:
        r[1] = 0;
        r[2] = 0;
        r[3] = 0;
#if XCP_ENABLE_TIMESTAMP
        put32(r + 4, xcp_port_timestamp());
#else
        put32(r + 4, 0);
#endif
        rl = 8;
        break;

    case CC_GET_DAQ_PROCESSOR_INFO:
        /* dynamic config, prescaler, optional timestamp */
        r[1] = (uint8_t)(0x01 | 0x02 | (XCP_ENABLE_TIMESTAMP ? 0x10 : 0x00));
        put16(r + 2, x.n_daq);          /* MAX_DAQ: currently allocated */
        put16(r + 4, x.n_events ? x.n_events : XCP_MAX_EVENT);
        r[6] = 0;                       /* MIN_DAQ */
        r[7] = 0;                       /* key: absolute ODT number, no AE */
        rl = 8;
        break;

    case CC_GET_DAQ_RESOLUTION_INFO:
        r[1] = 1;
        r[2] = (uint8_t)MAX_ENTRY_SIZE;
        r[3] = 1;
        r[4] = 0;
        r[5] = (uint8_t)(XCP_ENABLE_TIMESTAMP ? (0x04 | (XCP_TIMESTAMP_UNIT << 4)) : 0);
        put16(r + 6, XCP_ENABLE_TIMESTAMP ? XCP_TIMESTAMP_TICKS : 0);
        rl = 8;
        break;

    case CC_GET_DAQ_EVENT_INFO: {
        uint16_t ev;
        const char *name = 0;
        NEED(4);
        ev = get16(c + 2);
        if (ev >= (x.n_events ? x.n_events : XCP_MAX_EVENT))
            FAIL(ERR_OUT_OF_RANGE);
        r[1] = 0x04;                    /* DAQ direction supported */
        r[2] = 0xFF;                    /* MAX_DAQ_LIST: no limit */
        r[3] = 0;
        r[4] = 0;
        r[5] = 0;
        r[6] = 0;
        if (ev < x.n_events) {
            name = x.events[ev].name;
            r[4] = x.events[ev].cycle;
            r[5] = x.events[ev].unit;
        }
        if (name) {
            r[3] = (uint8_t)strlen(name);
            x.mta = (uint8_t *)(uintptr_t)name;
        }
        rl = 7;
        break;
    }

    case CC_SET_REQUEST:
        /* Mode bits 0..2 are the store/clear requests. DAQ_RUNNING stays owned by the slave. */
        NEED(4);
        x.session = (uint8_t)(c[1] & 0x07);
        break;

    case CC_GET_SEED:
        /* No resource is protected, so the seed length is 0. */
        NEED(3);
        r[1] = 0;
        rl = 2;
        break;

    case CC_UNLOCK:
        /* Nothing is locked. Protection status remains 0. */
        NEED(2);
        r[1] = 0;
        rl = 2;
        break;

    case CC_TRANSPORT_LAYER_CMD:
    case CC_USER_CMD:
        /* No transport sub-commands and no user commands are defined. */
        FAIL(ERR_OUT_OF_RANGE);

    case CC_DOWNLOAD_NEXT:
    case CC_DOWNLOAD_MAX:
        /* Block transfer mode is not advertised in GET_COMM_MODE_INFO. */
        FAIL(ERR_SEQUENCE);

    case CC_MODIFY_BITS: {
        uint32_t v, ma, mx;
        uint8_t s;
        NEED(6);
        s = c[1];
        if (s > 31)
            FAIL(ERR_OUT_OF_RANGE);
        if (!XCP_READ_ALLOWED(x.mta, 4) || !XCP_WRITE_ALLOWED(x.mta, 4))
            FAIL(ERR_ACCESS_DENIED);
        ma = get16(c + 2);
        mx = get16(c + 4);
        v = (uint32_t)x.mta[0] | ((uint32_t)x.mta[1] << 8) | ((uint32_t)x.mta[2] << 16) | ((uint32_t)x.mta[3] << 24);
        v = (v & ~(((uint32_t)ma) << s)) ^ (((uint32_t)mx) << s);
        x.mta[0] = (uint8_t)v;
        x.mta[1] = (uint8_t)(v >> 8);
        x.mta[2] = (uint8_t)(v >> 16);
        x.mta[3] = (uint8_t)(v >> 24);
        break;
    }

    case CC_GET_PAG_PROCESSOR_INFO:
        /* One segment, no freeze. */
        r[1] = 1;
        r[2] = 0;
        rl = 3;
        break;

    case CC_GET_SEGMENT_INFO:
        NEED(3);
        if (c[2] != 0)
            FAIL(ERR_OUT_OF_RANGE);
        memset(r + 1, 0, 7);
        if (c[1] == 0)
            r[2] = 1;                   /* MAX_PAGES */
        else if (c[1] > 2)
            FAIL(ERR_OUT_OF_RANGE);
        rl = 8;
        break;

    case CC_GET_PAGE_INFO:
        NEED(4);
        if (c[2] != 0 || c[3] != 0)
            FAIL(ERR_PAGE_NOT_VALID);
        r[1] = 0;
        r[2] = 0;
        rl = 3;
        break;

    case CC_SET_SEGMENT_MODE:
        NEED(3);
        if (c[1] != 0 || c[2] != 0)
            FAIL(ERR_MODE_NOT_VALID);
        break;

    case CC_GET_SEGMENT_MODE:
        NEED(3);
        if (c[2] != 0)
            FAIL(ERR_OUT_OF_RANGE);
        r[1] = 0;
        rl = 2;
        break;

    case CC_COPY_CAL_PAGE:
        NEED(5);
        if (c[1] != 0 || c[3] != 0)
            FAIL(ERR_OUT_OF_RANGE);
        if (c[2] != 0 || c[4] != 0)
            FAIL(ERR_PAGE_NOT_VALID);
        break;

    case CC_CLEAR_DAQ_LIST: {
        uint16_t d, i;
        daq_t *dq;
        NEED(4);
        d = get16(c + 2);
        if (d >= x.n_daq)
            FAIL(ERR_OUT_OF_RANGE);
        dq = &x.daq[d];
        daq_stop(dq);
        dq->mode = 0;
        for (i = 0; i < dq->n_odt; i++) {
            odt_t *o = &x.odt[dq->first_odt + i];
            uint16_t e;
            for (e = 0; e < o->n_entries; e++) {
                x.entry[o->first_entry + e].ptr = 0;
                x.entry[o->first_entry + e].size = 0;
            }
        }
        break;
    }

    case CC_READ_DAQ:
        if (x.wr_entry >= x.wr_end)
            FAIL(ERR_SEQUENCE);
        r[1] = 0xFF;
        r[2] = x.entry[x.wr_entry].size;
        r[3] = 0;
        put32(r + 4, (uint32_t)(uintptr_t)x.entry[x.wr_entry].ptr);
        x.wr_entry++;
        rl = 8;
        break;

    case CC_GET_DAQ_LIST_INFO:
        /* Dynamic DAQ only: there are no predefined lists. */
        FAIL(ERR_OUT_OF_RANGE);

    case CC_WRITE_DAQ_MULTIPLE: {
        uint8_t n, i;
        NEED(2);
        n = c[1];
        if (n == 0 || (uint16_t)(2 + (uint16_t)n * 7) > len)
            FAIL(ERR_OUT_OF_RANGE);
        for (i = 0; i < n; i++) {
            const uint8_t *e = c + 2 + (uint16_t)i * 7;
            uint8_t *p;
            if (x.wr_entry >= x.wr_end)
                FAIL(ERR_SEQUENCE);
            if (x.running)
                FAIL(ERR_DAQ_CONFIG);
#if MAX_ENTRY_SIZE < 255
            if (e[1] > MAX_ENTRY_SIZE)
                FAIL(ERR_OUT_OF_RANGE);
#endif
            p = XCP_ADDR_TO_PTR(get32(e + 3), e[2]);
            if (!XCP_READ_ALLOWED(p, e[1]))
                FAIL(ERR_ACCESS_DENIED);
            x.entry[x.wr_entry].ptr = p;
            x.entry[x.wr_entry].size = e[1];
            x.wr_entry++;
        }
        break;
    }

    case CC_TIME_CORRELATION_PROPERTIES:
        /* One free-running slave clock. No grandmaster, no sync. */
        memset(r + 1, 0, 7);
        r[1] = 0x01;
        r[2] = 0x01;
        rl = 8;
        break;

    default:
        /* PROGRAM_START (0xD2) through PROGRAM_VERIFY (0xC8): the PGM
         * resource is not set in CONNECT, so these are unavailable rather
         * than unknown. */
        if (c[0] <= CC_PROGRAM_START && c[0] >= CC_PROGRAM_VERIFY)
            FAIL(ERR_RESOURCE_TEMPORARY_NOT_ACCESSIBLE);
        FAIL(ERR_CMD_UNKNOWN);
    }

done:
    if (err != 0xFF) {
        r[0] = PID_ERR;
        r[1] = err;
        rl = 2;
    } else {
        r[0] = PID_RES;
    }
    if (x.send)
        (void)x.send(x.send_ctx, r, rl);
    UNLOCK();
}

/* ---- [LEN][CTR] framing --------------------------------------------------- */
uint8_t *xcp_frame(uint8_t *pkt, uint16_t len, uint16_t *ctr)
{
    uint8_t *f = pkt - XCP_TL_HEADROOM;
    uint16_t n = (*ctr)++;
    f[0] = (uint8_t)len;
    f[1] = (uint8_t)(len >> 8);
    f[2] = (uint8_t)n;
    f[3] = (uint8_t)(n >> 8);
    return f;
}

void xcp_deframer_reset(xcp_deframer_t *d)
{
    d->pos = 0;
    d->len = 0;
}

uint8_t xcp_deframer_busy(const xcp_deframer_t *d)
{
    return d->pos != 0;
}

void xcp_deframer_feed(xcp_deframer_t *d, const uint8_t *data, size_t n)
{
    while (n--) {
        uint8_t b = *data++;
        if (d->pos < 4) {
            d->hdr[d->pos++] = b;
            if (d->pos == 4) {
                d->len = (uint16_t)(d->hdr[0] | ((uint16_t)d->hdr[1] << 8));
                if (d->len == 0)
                    d->pos = 0;
            }
            continue;
        }
        /* Oversized frames are swallowed so a byte stream stays in sync. */
        if ((uint16_t)(d->pos - 4) < XCP_MAX_CTO)
            d->buf[d->pos - 4] = b;
        d->pos++;
        if ((uint16_t)(d->pos - 4) == d->len) {
            uint16_t len = d->len;
            d->pos = 0;
            if (len <= XCP_MAX_CTO)
                xcp_command(d->buf, len);
        }
    }
}

/* ---- CAN glue --------------------------------------------------------------- */
static xcp_can_tx_fn can_tx;
static void *can_ctx;
static uint32_t can_id;

static int can_send(void *ctx, uint8_t *pkt, uint16_t len)
{
    (void)ctx;
    if (len > 8)
        return -1;
    return can_tx(can_ctx, can_id, pkt, (uint8_t)len);
}

void xcp_can_init(xcp_can_tx_fn tx, void *ctx, uint32_t tx_id)
{
    can_tx = tx;
    can_ctx = ctx;
    can_id = tx_id;
    xcp_init(can_send, 0);
}

void xcp_can_rx(const uint8_t *data, uint8_t dlc)
{
    xcp_command(data, dlc);
}
