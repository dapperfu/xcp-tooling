/* AVR-sized configuration with a test address space, for tests/test_core.c */
#include <stdint.h>
#define XCP_MAX_CTO 16
#define XCP_MAX_DTO 32
#define XCP_MAX_DAQ 2
#define XCP_MAX_ODT 4
#define XCP_MAX_ODT_ENTRY 16
#define XCP_ENABLE_TIMESTAMP 1
uint8_t *test_addr(uint32_t a);
#define XCP_ADDR_TO_PTR(addr, ext) test_addr(addr)
