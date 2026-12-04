/* Fixture for tests/generate.rs. Linked non-PIE, it prints the address the
 * running program sees for every object the A2L must describe:
 *   <a2l name> <address> <bytes>
 *   mask <a2l name> <bit mask>
 *   event <name> <channel>
 * so the generated file is checked against the image, not against the tool. */
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include "xcp.h"

typedef enum { MODE_OFF, MODE_RUN, MODE_FAULT = 7 } mode_t_;
enum sign { NEG = -2, POS = 2 };

typedef struct {
    float kp;
    float ki;
    int16_t limit[3];
    uint8_t enabled : 1;
    uint8_t gear : 3;
    mode_t_ mode;
} pid_t_;

typedef struct {
    uint16_t rpm;
    struct {
        int32_t x;
        double y;
    } pos;
} wheel_t;

/* The macro pastes the name, so an array goes through a typedef. */
typedef int8_t matrix_t[2][3];
typedef wheel_t wheels_t[2];
typedef uint16_t table_t[8];

volatile uint32_t XCP_MEAS(fx_counter, "10ms");
volatile float XCP_MEAS(fx_sine, "10ms");
double XCP_MEAS(fx_slow, "100ms");
matrix_t XCP_MEAS(fx_matrix, "100ms");
wheels_t XCP_MEAS(fx_wheel, "100ms");
mode_t_ XCP_MEAS(fx_mode, "10ms");
enum sign XCP_MEAS(fx_sign, "10ms");
_Bool XCP_MEAS(fx_flag, "10ms");
static int64_t XCP_MEAS(fx_static, "1ms");

/* The macro declares; an initializer goes on a definition before it. */
float fx_gain = 1.5f;
float XCP_CAL(fx_gain);
table_t fx_table = {1, 2, 3};
table_t XCP_CAL(fx_table);
pid_t_ fx_pid = {.kp = 2.0f};
pid_t_ XCP_CAL(fx_pid);
const uint8_t fx_const = 9;
const uint8_t XCP_CAL(fx_const);

/* Not annotated: only listed with --all. */
uint32_t fx_plain = 5;

int fx_other_static(void);
extern const xcp_symbol_t __start_xcp_symbols[], __stop_xcp_symbols[];

#define ROW(name, obj) printf("%s %lu %lu\n", name, (unsigned long)(uintptr_t)&(obj), (unsigned long)sizeof(obj))

int main(void)
{
    ROW("fx_counter", fx_counter);
    ROW("fx_sine", fx_sine);
    ROW("fx_slow", fx_slow);
    ROW("fx_matrix", fx_matrix);
    ROW("fx_wheel[0].rpm", fx_wheel[0].rpm);
    ROW("fx_wheel[0].pos.x", fx_wheel[0].pos.x);
    ROW("fx_wheel[0].pos.y", fx_wheel[0].pos.y);
    ROW("fx_wheel[1].rpm", fx_wheel[1].rpm);
    ROW("fx_wheel[1].pos.x", fx_wheel[1].pos.x);
    ROW("fx_wheel[1].pos.y", fx_wheel[1].pos.y);
    ROW("fx_mode", fx_mode);
    ROW("fx_sign", fx_sign);
    ROW("fx_flag", fx_flag);
    ROW("fx_static", fx_static);
    ROW("fx_gain", fx_gain);
    ROW("fx_table", fx_table);
    ROW("fx_pid.kp", fx_pid.kp);
    ROW("fx_pid.ki", fx_pid.ki);
    ROW("fx_pid.limit", fx_pid.limit);
    ROW("fx_pid.mode", fx_pid.mode);
    ROW("fx_const", fx_const);
    /* Bit-fields have no address: report the byte that holds them. */
    printf("fx_pid.enabled %lu 1\n", (unsigned long)((uintptr_t)&fx_pid + offsetof(pid_t_, limit) + sizeof(fx_pid.limit)));
    printf("fx_pid.gear %lu 1\n", (unsigned long)((uintptr_t)&fx_pid + offsetof(pid_t_, limit) + sizeof(fx_pid.limit)));
    /* Read the bit-field layout back from memory. */
    fx_pid.enabled = 1;
    fx_pid.gear = 0;
    printf("mask fx_pid.enabled %u\n", *((uint8_t *)&fx_pid + offsetof(pid_t_, limit) + sizeof(fx_pid.limit)));
    fx_pid.enabled = 0;
    fx_pid.gear = 7;
    printf("mask fx_pid.gear %u\n", *((uint8_t *)&fx_pid + offsetof(pid_t_, limit) + sizeof(fx_pid.limit)));
    /* Event channels as xcp_symbols_bind() numbers them: first use in the section. */
    {
        const xcp_symbol_t *s, *seen;
        unsigned channel = 0;
        for (s = __start_xcp_symbols; s < __stop_xcp_symbols; s++) {
            if (!s->event[0])
                continue;
            for (seen = __start_xcp_symbols; seen < s; seen++)
                if (strcmp(seen->event, s->event) == 0)
                    break;
            if (seen == s)
                printf("event %s %u\n", s->event, channel++);
        }
    }
    return fx_other_static();
}
