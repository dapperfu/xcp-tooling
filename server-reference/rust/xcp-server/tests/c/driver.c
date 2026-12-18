/* The C core under the differential test (differential.rs).
 *
 * Reads a stream of operations from stdin, applies it to xcp_core.c and
 * prints what happened; the test does the same with the Rust core and
 * compares the two texts.
 *
 *   'C' len(u16, little endian) bytes   a command packet
 *   'E' channel(u8)                     an event
 *   'D'                                 disconnect
 *
 * Both cores serve the same memory window at a fixed address. Its lower
 * half is writable. The C core keeps the station identifier and the event
 * names in its own image and reads them with UPLOAD, so reading the image
 * is allowed here; the test never asks for more than those texts.
 */
#include <stdio.h>
#include <sys/mman.h>
#include "xcp.h"

#define BASE 0x10000000UL
#define SIZE 0x10000UL

extern char __executable_start, end;

static uint32_t ts;

uint32_t xcp_port_timestamp(void)
{
    ts += 10000;
    return ts;
}

static int in_range(unsigned long a, unsigned long len, unsigned long base, unsigned long size)
{
    return a >= base && len <= size && (a - base) <= (size - len);
}

int diff_mem_ok(const void *ptr, unsigned long len, int write)
{
    unsigned long a = (unsigned long)ptr;
    unsigned long image = (unsigned long)&__executable_start;

    if (in_range(a, len, BASE, write ? SIZE / 2 : SIZE))
        return 1;
    return !write && in_range(a, len, image, (unsigned long)&end - image);
}

static int send(void *ctx, uint8_t *pkt, uint16_t len)
{
    (void)ctx;
    printf("T");
    for (unsigned i = 0; i < len; i++)
        printf(" %02x", pkt[i]);
    printf("\n");
    return 0;
}

static const xcp_event_desc_t events[] = {{"10ms", 10, 6}, {"100ms", 100, 6}};

int main(void)
{
    static uint8_t pkt[65536];
    uint8_t *m = mmap((void *)BASE, SIZE, PROT_READ | PROT_WRITE,
                      MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
    int k;

    if (m == MAP_FAILED)
        return 1;
    for (unsigned i = 0; i < SIZE; i++)
        m[i] = (uint8_t)(i * 7 + 3);
    xcp_init(send, 0);
    xcp_set_events(events, 2);

    while ((k = getchar()) != EOF) {
        if (k == 'E') {
            int e = getchar();
            printf("E\n");
            xcp_event((uint16_t)e);
        } else if (k == 'D') {
            printf("D\n");
            xcp_disconnect();
        } else {
            unsigned n = (unsigned)getchar();
            n |= (unsigned)getchar() << 8;
            for (unsigned i = 0; i < n; i++)
                pkt[i] = (uint8_t)getchar();
            printf("C\n");
            xcp_command(pkt, (uint16_t)n);
        }
    }

    unsigned long s = 0;
    for (unsigned i = 0; i < SIZE; i++)
        s = s * 31 + m[i];
    printf("MEM %lx\n", s);
    return 0;
}
