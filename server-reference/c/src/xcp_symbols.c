/* xcp_symbols.c - bind XCP_MEAS / XCP_CAL records to event channels.
 *
 * The linker provides __start_xcp_symbols and __stop_xcp_symbols when any
 * translation unit emits section xcp_symbols. Both symbols are weak so an
 * image with no annotations still links.
 */
#include <string.h>
#include "xcp.h"

#if defined(__GNUC__)
extern const xcp_symbol_t __start_xcp_symbols[] __attribute__((weak));
extern const xcp_symbol_t __stop_xcp_symbols[] __attribute__((weak));
#else
static const xcp_symbol_t xcp_no_syms[1];
#define __start_xcp_symbols xcp_no_syms
#define __stop_xcp_symbols xcp_no_syms
#endif

static xcp_event_desc_t sym_events[XCP_MAX_EVENT];

uint16_t xcp_symbol_count(void)
{
#if defined(__GNUC__)
    if (!__start_xcp_symbols || !__stop_xcp_symbols || &__stop_xcp_symbols[0] < &__start_xcp_symbols[0])
        return 0;
    return (uint16_t)(__stop_xcp_symbols - __start_xcp_symbols);
#else
    return 0;
#endif
}

void xcp_symbols_bind(void)
{
    const xcp_symbol_t *s;
    const xcp_symbol_t *end;
    uint8_t n = 0;

    if (xcp_symbol_count() == 0)
        return;
    s = __start_xcp_symbols;
    end = __stop_xcp_symbols;
    for (; s < end; s++) {
        uint8_t i;
        if (!s->event || s->event[0] == '\0')
            continue;
        for (i = 0; i < n; i++) {
            if (strcmp(sym_events[i].name, s->event) == 0)
                break;
        }
        if (i < n)
            continue;
        if (n >= XCP_MAX_EVENT)
            break;
        sym_events[n].name = s->event;
        sym_events[n].cycle = 0;
        sym_events[n].unit = 6;
        n++;
    }
    if (n)
        xcp_set_events(sym_events, n);
}
