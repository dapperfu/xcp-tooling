/* Wave math of the demo server, shared by demo.c and test_waves.c.
 * Mirrors server-rust/src/main.rs. */
#ifndef DEMO_WAVES_H
#define DEMO_WAVES_H

#include <math.h>

#define DEMO_TICK_S 0.01
#define DEMO_TAU 6.283185307179586

/* Advance a cycle position in 0..1 by one tick at freq Hz. Non-finite or
 * non-positive frequencies hold it. */
static inline double demo_advance(double cycle, float freq)
{
    double f = (double)freq;
    if (!isfinite(f) || f <= 0.0)
        return cycle;
    cycle = fmod(cycle + f * DEMO_TICK_S, 1.0);
    return cycle < 0.0 ? cycle + 1.0 : cycle;
}

/* Position in 0..1 after a phase lag in degrees. */
static inline double demo_lagged(double cycle, float phase_deg)
{
    double ph = isfinite(phase_deg) ? (double)phase_deg : 0.0;
    double p = fmod(cycle - ph / 360.0, 1.0);
    return p < 0.0 ? p + 1.0 : p;
}

static inline float demo_sine(double p) { return (float)sin(DEMO_TAU * p); }
static inline float demo_square(double p) { return p < 0.5 ? 1.0f : -1.0f; }
static inline float demo_sawtooth(double p) { return (float)(2.0 * p - 1.0); }

#endif
