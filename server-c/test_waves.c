/* Same checks as the tests in server-rust/src/main.rs. */
#include <assert.h>
#include <math.h>
#include <stdio.h>
#include "waves.h"

int main(void)
{
    for (int i = 0; i < 1000; i++) {
        double p = i / 1000.0;
        float v[3] = { demo_sine(p), demo_square(p), demo_sawtooth(p) };
        for (int k = 0; k < 3; k++)
            assert(v[k] >= -1.0f && v[k] <= 1.0f);
    }
    assert(demo_square(0.25) == 1.0f);
    assert(demo_square(0.75) == -1.0f);
    assert(fabsf(demo_sine(0.25) - 1.0f) < 1e-6f);
    assert(fabs(demo_advance(0.995, 1.0f) - 0.005) < 1e-9);
    assert(demo_advance(0.3, 0.0f) == 0.3);
    assert(demo_advance(0.3, NAN) == 0.3);
    assert(fabs(demo_lagged(0.0, 90.0f) - 0.75) < 1e-9);
    assert(fabs(demo_lagged(0.5, -90.0f) - 0.75) < 1e-9);
    puts("waves ok");
    return 0;
}
