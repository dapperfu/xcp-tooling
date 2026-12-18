/* xcp_config.h - compile-time configuration with defaults.
 *
 * Override any macro with -D on the command line, or drop an "xcp_cfg.h"
 * on the include path (or point -DXCP_CFG_HEADER='"my_cfg.h"' at one).
 */
#ifndef XCP_CONFIG_H
#define XCP_CONFIG_H

#if defined(XCP_CFG_HEADER)
#  include XCP_CFG_HEADER
#elif defined(__has_include)
#  if __has_include("xcp_cfg.h")
#    include "xcp_cfg.h"
#  endif
#endif

/* Small 8-bit targets get a tiny footprint by default. */
#if !defined(XCP_SMALL)
#  if defined(__AVR__)
#    define XCP_SMALL 1
#  else
#    define XCP_SMALL 0
#  endif
#endif

/* Maximum command/response packet size in bytes (8..255). */
#ifndef XCP_MAX_CTO
#  define XCP_MAX_CTO (XCP_SMALL ? 16 : 248)
#endif
/* Maximum DAQ packet size in bytes (8..65535). */
#ifndef XCP_MAX_DTO
#  define XCP_MAX_DTO (XCP_SMALL ? 32 : 248)
#endif

/* Static DAQ pool: number of DAQ lists, ODTs (all lists, <=252) and ODT
 * entries (all ODTs) the master may allocate. */
#ifndef XCP_MAX_DAQ
#  define XCP_MAX_DAQ (XCP_SMALL ? 2 : 8)
#endif
#ifndef XCP_MAX_ODT
#  define XCP_MAX_ODT (XCP_SMALL ? 4 : 32)
#endif
#ifndef XCP_MAX_ODT_ENTRY
#  define XCP_MAX_ODT_ENTRY (XCP_SMALL ? 16 : 256)
#endif

/* Number of event channels reported to the master (xcp_event(0..N-1)). */
#ifndef XCP_MAX_EVENT
#  define XCP_MAX_EVENT 4
#endif

/* Station identifier returned by GET_ID type 0/1 (A2L name without path). */
#ifndef XCP_STATION_ID
#  define XCP_STATION_ID "xcp_server"
#endif

/* DAQ timestamps: 4-byte field in the first ODT of each list.
 * When enabled the port must provide uint32_t xcp_port_timestamp(void).
 * The Arduino, POSIX and FreeRTOS ports do so (1 us resolution). */
#ifndef XCP_ENABLE_TIMESTAMP
#  if defined(ARDUINO) || defined(__unix__) || defined(__APPLE__) || defined(XCP_USE_FREERTOS)
#    define XCP_ENABLE_TIMESTAMP 1
#  else
#    define XCP_ENABLE_TIMESTAMP 0
#  endif
#endif
/* ASAM unit code: 0=1ns 1=10ns 2=100ns 3=1us 4=10us 5=100us 6=1ms 7=10ms 8=100ms 9=1s */
#ifndef XCP_TIMESTAMP_UNIT
#  define XCP_TIMESTAMP_UNIT 3
#endif
#ifndef XCP_TIMESTAMP_TICKS
#  define XCP_TIMESTAMP_TICKS 1
#endif

/* Locking around command processing and DAQ sampling. Needed when
 * xcp_event() and xcp_command() run in different tasks/ISRs.
 * When enabled the port provides xcp_port_lock()/xcp_port_unlock(). */
#ifndef XCP_ENABLE_LOCK
#  if defined(XCP_USE_FREERTOS)
#    define XCP_ENABLE_LOCK 1
#  else
#    define XCP_ENABLE_LOCK 0
#  endif
#endif

/* Address translation hook: XCP (addr, ext) -> pointer.
 * AVR map/ELF data addresses carry a 0x800000 offset which is masked off. */
#ifndef XCP_ADDR_TO_PTR
#  if defined(__AVR__)
#    define XCP_ADDR_TO_PTR(addr, ext) ((uint8_t *)(uint16_t)((addr) & 0xFFFFu))
#  else
#    define XCP_ADDR_TO_PTR(addr, ext) ((uint8_t *)(uintptr_t)(addr))
#  endif
#endif

/* Calibration write-protect hook: return non-zero if [ptr, ptr+len) may be
 * written by DOWNLOAD / SHORT_DOWNLOAD. */
#ifndef XCP_WRITE_ALLOWED
#  define XCP_WRITE_ALLOWED(ptr, len) 1
#endif
/* Read-protect hook for UPLOAD / DAQ. */
#ifndef XCP_READ_ALLOWED
#  define XCP_READ_ALLOWED(ptr, len) 1
#endif

/* Bytes reserved in front of every packet handed to the transport so it can
 * prepend its header without copying. */
#define XCP_TL_HEADROOM 4

#endif /* XCP_CONFIG_H */
