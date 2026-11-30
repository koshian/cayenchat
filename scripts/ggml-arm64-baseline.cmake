# Answers ggml's CPU feature probes for a baseline ARMv8.0 build (#1177).
#
# llama.cpp built with MSVC on ARM needs GGML_NATIVE=ON, which makes
# ggml-cpu/CMakeLists.txt compile and run a test program on the build machine
# for each feature and tune the binary to the result. A package built that way
# only runs on CPUs with the runner's features. A probe is skipped when its
# result variable is already in the CMake cache, so these are set in advance,
# with dotprod, i8mm, SVE and SME off. FMA is mandatory in ARMv8-A.
#
# Passed through CMAKE_PROJECT_INCLUDE, which CMake reads right after project()
# and the llama-cpp-sys-2 build script forwards from the environment.
set(GGML_MACHINE_SUPPORTS_dotprod OFF CACHE BOOL "ggml probe preset" FORCE)
set(GGML_MACHINE_SUPPORTS_i8mm OFF CACHE BOOL "ggml probe preset" FORCE)
set(GGML_MACHINE_SUPPORTS_sve OFF CACHE BOOL "ggml probe preset" FORCE)
set(GGML_MACHINE_SUPPORTS_sme OFF CACHE BOOL "ggml probe preset" FORCE)
set(GGML_MACHINE_SUPPORTS_fma ON CACHE BOOL "ggml probe preset" FORCE)
