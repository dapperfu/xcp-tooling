/* A second translation unit with a static of the same name as fixture.c. */
#include <stdint.h>
#include <stdio.h>
#include "xcp.h"

static int16_t XCP_MEAS(fx_static, "1ms");

int fx_other_static(void)
{
    printf("fixture_b.fx_static %lu %lu\n", (unsigned long)(uintptr_t)&fx_static, (unsigned long)sizeof(fx_static));
    return 0;
}
