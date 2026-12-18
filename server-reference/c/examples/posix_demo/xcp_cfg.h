/* xcp_cfg.h for the host demo: big packets, and memory access restricted to
 * the program image so a wrong address returns an error instead of a crash. */
#ifndef XCP_CFG_H
#define XCP_CFG_H

#define XCP_STATION_ID    "xcp_demo"
#define XCP_MAX_CTO       248
#define XCP_MAX_DTO       1400
#define XCP_MAX_DAQ       16
#define XCP_MAX_ODT       64
#define XCP_MAX_ODT_ENTRY 1024

#ifdef __cplusplus
extern "C" {
#endif
int demo_mem_ok(const void *p, unsigned long len, int write);
#ifdef __cplusplus
}
#endif
#define XCP_READ_ALLOWED(p, n)  demo_mem_ok((p), (unsigned long)(n), 0)
#define XCP_WRITE_ALLOWED(p, n) demo_mem_ok((p), (unsigned long)(n), 1)

#endif
