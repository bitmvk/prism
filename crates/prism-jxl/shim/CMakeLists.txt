# Builds Prism's encode shim and the parts of the vendored libjxl it links (see build.rs).
cmake_minimum_required(VERSION 3.16)
project(prism_jxl C CXX)

add_subdirectory(../libjxl libjxl)

add_library(prism_jxl_shim STATIC shim.c)
target_link_libraries(prism_jxl_shim PRIVATE jxl jxl_threads)
target_compile_definitions(prism_jxl_shim PRIVATE JXL_STATIC_DEFINE JXL_THREADS_STATIC_DEFINE)
