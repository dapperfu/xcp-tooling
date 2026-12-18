cmake_minimum_required(VERSION 3.13)
project(xcp_demo_c C)

# XCP demo server in C on SocketCAN, built on the reference C core.
set(CMAKE_C_STANDARD 99)
if(NOT CMAKE_BUILD_TYPE)
  set(CMAKE_BUILD_TYPE RelWithDebInfo)
endif()

set(XCP_REF ${CMAKE_SOURCE_DIR}/../server-reference/c/src)

# Non-PIE so addresses fit XCP's 32 bits and match the ELF; -g keeps DWARF
# for xcp-a2l.
add_executable(xcp_demo_c demo.c
  ${XCP_REF}/xcp_core.c ${XCP_REF}/xcp_symbols.c ${XCP_REF}/xcp_socketcan.c)
target_include_directories(xcp_demo_c PRIVATE ${XCP_REF})
target_compile_definitions(xcp_demo_c PRIVATE XCP_MAX_CTO=8 XCP_MAX_DTO=8)
target_compile_options(xcp_demo_c PRIVATE -g -fno-pie -fdata-sections -Wall -Wextra)
target_link_options(xcp_demo_c PRIVATE -no-pie -Wl,-Map,${CMAKE_BINARY_DIR}/xcp_demo_c.map)
target_link_libraries(xcp_demo_c PRIVATE m)

enable_testing()
add_executable(test_waves test_waves.c)
target_include_directories(test_waves PRIVATE ${XCP_REF})
target_link_libraries(test_waves PRIVATE m)
add_test(NAME waves COMMAND test_waves)
