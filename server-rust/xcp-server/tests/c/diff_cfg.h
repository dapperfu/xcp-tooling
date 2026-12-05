/* Configuration of the C core in the differential test (differential.rs).
 * The DIFF_* values come from the compiler command line. */
#ifndef DIFF_CFG_H
#define DIFF_CFG_H

#define XCP_STATION_ID       "xcp_diff"
#define XCP_MAX_CTO          DIFF_CTO
#define XCP_MAX_DTO          DIFF_DTO
#define XCP_MAX_DAQ          DIFF_DAQ
#define XCP_MAX_ODT          DIFF_ODT
#define XCP_MAX_ODT_ENTRY    DIFF_ENTRY
#define XCP_MAX_EVENT        2
#define XCP_ENABLE_LOCK      0
#define XCP_ENABLE_TIMESTAMP DIFF_TIMESTAMP

int diff_mem_ok(const void *ptr, unsigned long len, int write);
#define XCP_READ_ALLOWED(p, n)  diff_mem_ok((p), (unsigned long)(n), 0)
#define XCP_WRITE_ALLOWED(p, n) diff_mem_ok((p), (unsigned long)(n), 1)

#endif
