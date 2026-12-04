cmake_minimum_required(VERSION 3.13)
project(xcp_server C)

set(CMAKE_C_STANDARD 99)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE RelWithDebInfo)
endif()

# Core library. Consumers add their own xcp_cfg.h directory to the include
# path of this target (or pass -D overrides) to configure it.
add_library(xcp STATIC src/xcp_core.c src/xcp_posix.c src/xcp_symbols.c src/xcp_socketcan.c)
target_include_directories(xcp PUBLIC src)
target_compile_options(xcp PRIVATE -Wall -Wextra -Wpedantic -Wshadow -Wconversion)

if(UNIX)
  # Host demo ECU. Non-PIE so symbol addresses fit XCP's 32-bit address and
  # match the .map/ELF; -fdata-sections gives every variable its own map line
  # (address + size); -g keeps DWARF types for A2L generation.
  target_include_directories(xcp PUBLIC examples/posix_demo)
  add_executable(xcp_demo examples/posix_demo/main.c)
  target_compile_options(xcp_demo PRIVATE -g -fno-pie -fdata-sections -Wall -Wextra)
  target_link_options(xcp_demo PRIVATE -no-pie -Wl,-Map,${CMAKE_BINARY_DIR}/xcp_demo.map)
  target_link_libraries(xcp_demo PRIVATE xcp m)

  if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
    add_executable(xcp_demo_can examples/posix_demo/can_demo.c src/xcp_core.c src/xcp_symbols.c src/xcp_socketcan.c)
    target_include_directories(xcp_demo_can PRIVATE src)
    target_compile_definitions(xcp_demo_can PRIVATE XCP_MAX_CTO=8 XCP_MAX_DTO=8)
    target_compile_options(xcp_demo_can PRIVATE -g -fno-pie -fdata-sections -Wall -Wextra)
    target_link_options(xcp_demo_can PRIVATE -no-pie -Wl,-Map,${CMAKE_BINARY_DIR}/xcp_demo_can.map)
  endif()
endif()

# Tests: `ctest --test-dir build`
enable_testing()
if(UNIX)
  add_executable(test_core tests/test_core.c src/xcp_core.c src/xcp_symbols.c src/xcp_socketcan.c)
  target_include_directories(test_core PRIVATE src)
  target_compile_definitions(test_core PRIVATE
    XCP_CFG_HEADER="${CMAKE_SOURCE_DIR}/tests/test_cfg.h")
  add_test(NAME core COMMAND test_core)
  find_package(Python3 COMPONENTS Interpreter)
  if(Python3_FOUND)
    add_test(NAME demo COMMAND ${Python3_EXECUTABLE} ${CMAKE_SOURCE_DIR}/tests/test_demo.py)
  endif()
endif()
