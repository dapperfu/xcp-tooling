/* xcp_freertos.c - FreeRTOS port: mutex lock hooks, command task, event task. */
#if defined(XCP_USE_FREERTOS)

#include "FreeRTOS.h"
#include "task.h"
#include "semphr.h"
#include "xcp_freertos.h"

static SemaphoreHandle_t lock;
static TaskHandle_t event_task;
static const xcp_freertos_io_t *io;
static uint16_t tx_ctr;
static xcp_deframer_t rx;

void xcp_port_lock(void)   { xSemaphoreTake(lock, portMAX_DELAY); }
void xcp_port_unlock(void) { xSemaphoreGive(lock); }

#if XCP_ENABLE_TIMESTAMP
/* Tick based, scaled to microseconds. Override XCP_TIMESTAMP_UNIT and supply
 * your own xcp_port_timestamp() (-DXCP_FREERTOS_NO_TIMESTAMP) for a hardware timer. */
#ifndef XCP_FREERTOS_NO_TIMESTAMP
uint32_t xcp_port_timestamp(void)
{
    return (uint32_t)xTaskGetTickCount() * (uint32_t)(1000000UL / configTICK_RATE_HZ);
}
#endif
#endif

static int rtos_send(void *ctx, uint8_t *pkt, uint16_t len)
{
    uint8_t *f = xcp_frame(pkt, len, &tx_ctr);
    (void)ctx;
    return io->write(io->ctx, f, (size_t)len + XCP_TL_HEADROOM);
}

static void command_task(void *arg)
{
    uint8_t buf[32];
    (void)arg;
    for (;;) {
        size_t n = io->read(io->ctx, buf, sizeof buf, pdMS_TO_TICKS(100));
        if (n)
            xcp_deframer_feed(&rx, buf, n);
        else
            xcp_deframer_reset(&rx);    /* idle: drop partial frame */
    }
}

static void event_task_fn(void *arg)
{
    (void)arg;
    for (;;) {
        uint32_t bits = 0;
        uint8_t ch;
        xTaskNotifyWait(0, 0xFFFFFFFFUL, &bits, portMAX_DELAY);
        for (ch = 0; bits; ch++, bits >>= 1)
            if (bits & 1u)
                xcp_event(ch);
    }
}

void xcp_freertos_event_from_isr(uint8_t channel, void *higher_prio_task_woken)
{
    if (event_task)
        xTaskNotifyFromISR(event_task, 1UL << channel, eSetBits,
                           (BaseType_t *)higher_prio_task_woken);
}

int xcp_freertos_start(const xcp_freertos_io_t *io_, uint16_t stack_words, unsigned priority)
{
    io = io_;
    tx_ctr = 0;
    xcp_deframer_reset(&rx);
    lock = xSemaphoreCreateMutex();
    if (!lock)
        return -1;
    xcp_init(rtos_send, 0);
    if (xTaskCreate(command_task, "xcp", stack_words, 0, (UBaseType_t)priority, 0) != pdPASS)
        return -1;
    if (xTaskCreate(event_task_fn, "xcp_ev", stack_words, 0, (UBaseType_t)priority + 1, &event_task) != pdPASS)
        return -1;
    return 0;
}

#else
typedef int xcp_freertos_unused_t;
#endif
