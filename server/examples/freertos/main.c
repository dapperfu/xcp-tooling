/* FreeRTOS example. Build the library with -DXCP_USE_FREERTOS and provide
 * the two UART functions for your board. */
#include "FreeRTOS.h"
#include "task.h"
#include "xcp_freertos.h"

/* Board support: replace with your UART / USB CDC / socket driver. */
extern size_t board_uart_read(uint8_t *buf, size_t max, uint32_t timeout_ticks);
extern int board_uart_write(const uint8_t *buf, size_t len);

static size_t io_read(void *ctx, uint8_t *buf, size_t max, uint32_t to)
{
    (void)ctx;
    return board_uart_read(buf, max, to);
}
static int io_write(void *ctx, const uint8_t *buf, size_t len)
{
    (void)ctx;
    return board_uart_write(buf, len);
}
static const xcp_freertos_io_t io = { io_read, io_write, 0 };

volatile uint32_t XCP_MEAS(demo_counter, "10ms");
volatile float XCP_CAL(demo_gain);

static void control_task(void *arg)
{
    TickType_t wake = xTaskGetTickCount();
    (void)arg;
    for (;;) {
        demo_counter++;
        XCP_EVENT("10ms");
        vTaskDelayUntil(&wake, pdMS_TO_TICKS(10));
    }
}

/* From an interrupt use the deferred form:
 *   BaseType_t woken = pdFALSE;
 *   xcp_freertos_event_from_isr(1, &woken);
 *   portYIELD_FROM_ISR(woken);
 */

int main(void)
{
    demo_gain = 1.0f;
    XCP_BEGIN_RTOS(&io, 256, tskIDLE_PRIORITY + 2);
    xTaskCreate(control_task, "ctrl", 256, 0, tskIDLE_PRIORITY + 1, 0);
    vTaskStartScheduler();
    for (;;) {}
}
