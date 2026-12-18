/* xcp_freertos.h - FreeRTOS port. Build with -DXCP_USE_FREERTOS. */
#ifndef XCP_FREERTOS_H
#define XCP_FREERTOS_H

#include "xcp.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Byte-stream I/O the XCP task runs on (UART, USB CDC, TCP socket ...).
 * Framing is LEN/CTR as on Ethernet and SxI. */
typedef struct {
    /* Block up to `timeout_ticks` for data; return bytes read (0 = none). */
    size_t (*read)(void *ctx, uint8_t *buf, size_t max, uint32_t timeout_ticks);
    /* Write all `len` bytes; return 0 on success. */
    int (*write)(void *ctx, const uint8_t *buf, size_t len);
    void *ctx;
} xcp_freertos_io_t;

/* Create the mutex and the XCP tasks (command task + event task).
 * Returns 0 on success. `io` must stay valid. */
int xcp_freertos_start(const xcp_freertos_io_t *io, uint16_t stack_words, unsigned priority);

/* Trigger DAQ event `channel` (0..31) from an ISR; sampling runs in the XCP
 * event task. Pass the usual pxHigherPriorityTaskWoken pointer (BaseType_t *). */
void xcp_freertos_event_from_isr(uint8_t channel, void *higher_prio_task_woken);

/* From task context simply call xcp_event(channel) or XCP_EVENT("name"). */
#define XCP_BEGIN_RTOS(io, stack_words, priority) \
    xcp_freertos_start((io), (uint16_t)(stack_words), (unsigned)(priority))

#ifdef __cplusplus
}
#endif
#endif
