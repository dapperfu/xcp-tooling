/* Core unit test with the small (AVR-sized) configuration, driven through the
 * byte-stream deframer exactly as the Serial transport does. */
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include "xcp.h"

static uint8_t out[64][40];
static uint16_t out_len[64];
static int n_out;
static uint16_t tx_ctr;
static xcp_deframer_t rx;
static uint32_t fake_time;

uint32_t xcp_port_timestamp(void) { return fake_time; }

static int send(void *ctx, uint8_t *pkt, uint16_t len)
{
    uint8_t *f = xcp_frame(pkt, len, &tx_ctr);
    (void)ctx;
    assert(n_out < 64 && len + 4 <= 40);
    memcpy(out[n_out], f, (size_t)len + 4);
    out_len[n_out++] = (uint16_t)(len + 4);
    return 0;
}

/* send one command byte-by-byte, return pointer to the response packet */
static const uint8_t *cmd(const uint8_t *p, uint16_t n)
{
    uint8_t h[4] = { (uint8_t)n, (uint8_t)(n >> 8), 0, 0 };
    uint16_t i;
    n_out = 0;
    for (i = 0; i < 4; i++) xcp_deframer_feed(&rx, &h[i], 1);
    for (i = 0; i < n; i++) xcp_deframer_feed(&rx, &p[i], 1);
    return n_out ? out[0] + 4 : 0;
}
#define CMD(...) cmd((const uint8_t[]){ __VA_ARGS__ }, sizeof((const uint8_t[]){ __VA_ARGS__ }))
#define A32(a) (uint8_t)(a), (uint8_t)((a) >> 8), (uint8_t)((a) >> 16), (uint8_t)((a) >> 24)

static uint32_t XCP_MEAS(test_counter, "10ms");
static uint8_t XCP_CAL(test_gain);
static uint8_t mem[64];
static uint8_t *base;
/* test address space: offset into mem[] */
uint8_t *test_addr(uint32_t a) { return base + a; }

int main(void)
{
    const uint8_t *r;
    uint16_t ctr0;
    int i;
    base = mem;
    for (i = 0; i < 64; i++) mem[i] = (uint8_t)i;

    xcp_deframer_reset(&rx);
    xcp_init(send, 0);

    /* silent until CONNECT */
    assert(CMD(0xFD) == 0);
    r = CMD(0xFF, 0x00);
    assert(r && r[0] == 0xFF && r[3] == 16 && r[4] == 32 && r[5] == 0);
    assert(out_len[0] == 12 && out[0][0] == 8 && out[0][1] == 0);
    ctr0 = (uint16_t)(out[0][2] | out[0][3] << 8);
    r = CMD(0xFD);
    assert((uint16_t)(out[0][2] | out[0][3] << 8) == (uint16_t)(ctr0 + 1));

    /* upload limits: MAX_CTO-1 ok, more is refused */
    r = CMD(0xF4, 15, 0, 0, A32(10));
    assert(r[0] == 0xFF && r[1] == 10 && r[15] == 24);
    r = CMD(0xF4, 16, 0, 0, A32(10));
    assert(r[0] == 0xFE && r[1] == 0x22);
    /* MTA post-increment across UPLOADs */
    CMD(0xF6, 0, 0, 0, A32(4));
    r = CMD(0xF5, 2); assert(r[1] == 4 && r[2] == 5);
    r = CMD(0xF5, 2); assert(r[1] == 6 && r[2] == 7);
    /* download */
    CMD(0xF6, 0, 0, 0, A32(60));
    r = CMD(0xF0, 3, 0xAA, 0xBB, 0xCC);
    assert(r[0] == 0xFF && mem[60] == 0xAA && mem[62] == 0xCC && mem[63] == 63);
    r = CMD(0xF0, 3, 0xAA);                 /* truncated */
    assert(r[0] == 0xFE && r[1] == 0x21);
    r = CMD(0xED, 2, 0, 0, A32(0), 0x11, 0x22);
    assert(r[0] == 0xFF && mem[0] == 0x11 && mem[1] == 0x22);

    /* oversized frame is swallowed, stream stays in sync */
    {
        uint8_t big[4 + 40] = { 40, 0, 0, 0 };
        n_out = 0;
        xcp_deframer_feed(&rx, big, sizeof big);
        assert(n_out == 0 && !xcp_deframer_busy(&rx));
        r = CMD(0xFD); assert(r && r[0] == 0xFF);
    }

    /* pool limits (2 lists, 4 ODTs, 16 entries) */
    CMD(0xD6);
    r = CMD(0xD5, 0, 3, 0); assert(r[0] == 0xFE && r[1] == 0x30);
    r = CMD(0xD5, 0, 2, 0); assert(r[0] == 0xFF);
    r = CMD(0xD4, 0, 0, 0, 5); assert(r[0] == 0xFE && r[1] == 0x30);
    r = CMD(0xD4, 0, 0, 0, 2); assert(r[0] == 0xFF);
    r = CMD(0xD4, 0, 1, 0, 1); assert(r[0] == 0xFF);
    r = CMD(0xD3, 0, 0, 0, 0, 17); assert(r[0] == 0xFE && r[1] == 0x30);
    r = CMD(0xD3, 0, 0, 0, 0, 2); assert(r[0] == 0xFF);
    r = CMD(0xD3, 0, 0, 0, 1, 1); assert(r[0] == 0xFF);
    r = CMD(0xD3, 0, 1, 0, 0, 1); assert(r[0] == 0xFF);
    r = CMD(0xD4, 0, 1, 0, 1); assert(r[0] == 0xFE && r[1] == 0x29);  /* out of sequence */

    /* list 0: odt0 {mem[2..3], mem[8]} + ts, odt1 {mem[20..23]}; list 1: {mem[30]} prescaler 2 */
    CMD(0xE2, 0, 0, 0, 0, 0);
    CMD(0xE1, 0xFF, 2, 0, A32(2));
    CMD(0xE1, 0xFF, 1, 0, A32(8));
    CMD(0xE2, 0, 0, 0, 1, 0);
    CMD(0xE1, 0xFF, 4, 0, A32(20));
    CMD(0xE2, 0, 1, 0, 0, 0);
    CMD(0xE1, 0xFF, 1, 0, A32(30));
    r = CMD(0xE0, 0x10, 0, 0, 0, 0, 1, 0); assert(r[0] == 0xFF);
    r = CMD(0xE0, 0x00, 1, 0, 0, 0, 2, 0); assert(r[0] == 0xFF);
    r = CMD(0xE0, 0x02, 1, 0, 0, 0, 2, 0); assert(r[0] == 0xFE);      /* STIM refused */
    r = CMD(0xDE, 2, 0, 0); assert(r[1] == 0);
    r = CMD(0xDE, 2, 1, 0); assert(r[1] == 2);                        /* FIRST_PID of list 1 */
    xcp_event(0); assert(xcp_daq_running() == 0);
    r = CMD(0xDD, 1); assert(r[0] == 0xFF && xcp_daq_running() == 2);

    fake_time = 0x01020304; n_out = 0;
    xcp_event(1); assert(n_out == 0);                                 /* nothing on event 1 */
    xcp_event(0);
    assert(n_out == 2);                                               /* list1 prescaled away */
    {
        const uint8_t e0[] = { 8, 0, 0, 0, 0x00, 0x04, 0x03, 0x02, 0x01, 2, 3, 8 };
        assert(out_len[0] == 12 && memcmp(out[0], e0, 2) == 0 && memcmp(out[0] + 4, e0 + 4, 8) == 0);
        assert(out_len[1] == 9 && out[1][4] == 1 && out[1][5] == 20 && out[1][8] == 23);
    }
    n_out = 0; xcp_event(0);
    assert(n_out == 3 && out[2][4] == 2 && out[2][5] == 30 && out_len[2] == 6);

    /* config is locked while running; GET_STATUS shows DAQ_RUNNING */
    CMD(0xE2, 0, 0, 0, 0, 0);
    r = CMD(0xE1, 0xFF, 1, 0, A32(0)); assert(r[0] == 0xFE && r[1] == 0x2A);
    r = CMD(0xFD); assert(r[1] == 0x40);
    r = CMD(0xDE, 0, 1, 0); assert(xcp_daq_running() == 1);
    r = CMD(0xFE); assert(r[0] == 0xFF && !xcp_is_connected() && !xcp_daq_running());
    n_out = 0; xcp_event(0); assert(n_out == 0);

    /* ODT too large for one DTO is rejected at start */
    CMD(0xFF, 0);
    CMD(0xD6); CMD(0xD5, 0, 1, 0); CMD(0xD4, 0, 0, 0, 1); CMD(0xD3, 0, 0, 0, 0, 2);
    CMD(0xE2, 0, 0, 0, 0, 0);
    CMD(0xE1, 0xFF, 27, 0, A32(0));
    CMD(0xE1, 0xFF, 27, 0, A32(0));
    r = CMD(0xE1, 0xFF, 28, 0, A32(0)); assert(r[0] == 0xFE);          /* entry > DTO-1-4 / no slot */
    r = CMD(0xDE, 1, 0, 0); assert(r[0] == 0xFE && r[1] == 0x2A);

    assert(xcp_symbol_count() >= 2);
    assert(xcp_event_by_name("10ms") == 0);
    assert(&test_counter != 0 && &test_gain != 0);
    /* Standard commands outside the original calibration/DAQ subset. */
    r = CMD(0xF9, 0x01, 0, 0); assert(r[0] == 0xFF);
    r = CMD(0xFD); assert(r[1] & 0x01);
    r = CMD(0xF8, 0, 0x01); assert(r[0] == 0xFF && r[1] == 0);
    r = CMD(0xF7, 0); assert(r[0] == 0xFF && r[1] == 0);
    r = CMD(0xF2, 0); assert(r[0] == 0xFE && r[1] == 0x22);
    r = CMD(0xF1, 0); assert(r[0] == 0xFE && r[1] == 0x22);
    r = CMD(0xEF, 0); assert(r[0] == 0xFE && r[1] == 0x29);
    r = CMD(0xEE); assert(r[0] == 0xFE && r[1] == 0x29);
    r = CMD(0xE9); assert(r[0] == 0xFF && r[1] == 1);
    r = CMD(0xE8, 0, 0, 0, 0, 0); assert(r[0] == 0xFF && r[2] == 1);
    r = CMD(0xE7, 0, 0, 0); assert(r[0] == 0xFF);
    r = CMD(0xE6, 0, 0); assert(r[0] == 0xFF);
    r = CMD(0xE5, 0, 0); assert(r[0] == 0xFF && r[1] == 0);
    r = CMD(0xE4, 0, 0, 0, 0); assert(r[0] == 0xFF);
    r = CMD(0xD8, 0, 0); assert(r[0] == 0xFE && r[1] == 0x22);
    r = CMD(0xD2); assert(r[0] == 0xFE && r[1] == 0x33);
    r = CMD(0xC8); assert(r[0] == 0xFE && r[1] == 0x33);
    r = CMD(0xC6); assert(r[0] == 0xFF && r[1] == 0x01 && r[2] == 0x01);
    r = CMD(0xC5); assert(r[0] == 0xFE && r[1] == 0x20);

    puts("test_core: OK");
    return 0;
}
