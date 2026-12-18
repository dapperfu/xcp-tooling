/* Bare-metal super-loop example: no OS, no Arduino. Provide three board
 * functions (UART byte in/out and a tick) and add src/xcp_core.c to the build. */
#include "xcp.h"

extern int board_uart_getc(void);                        /* -1 if no byte */
extern void board_uart_write(const uint8_t *p, uint16_t n);
extern uint32_t board_millis(void);

volatile uint32_t XCP_MEAS(demo_counter, "10ms");
volatile float XCP_CAL(demo_gain);

static uint16_t tx_ctr;
static xcp_deframer_t rx;

static int send(void *ctx, uint8_t *pkt, uint16_t len)
{
    (void)ctx;
    board_uart_write(xcp_frame(pkt, len, &tx_ctr), (uint16_t)(len + XCP_TL_HEADROOM));
    return 0;
}

#if XCP_ENABLE_TIMESTAMP
/* Enable with -DXCP_ENABLE_TIMESTAMP=1 -DXCP_TIMESTAMP_UNIT=6 (1 ms). */
uint32_t xcp_port_timestamp(void) { return board_millis(); }
#endif

int main(void)
{
    uint32_t last = 0;
    demo_gain = 1.0f;
    xcp_deframer_reset(&rx);
    xcp_init(send, 0);
    for (;;) {
        int c;
        while ((c = board_uart_getc()) >= 0) {
            uint8_t b = (uint8_t)c;
            xcp_deframer_feed(&rx, &b, 1);
        }
        if (board_millis() - last >= 10) {
            last += 10;
            demo_counter++;
            XCP_EVENT("10ms");
        }
    }
}
