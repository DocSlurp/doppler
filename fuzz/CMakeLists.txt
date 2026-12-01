# DocSlurp libFuzzer harnesses (DOPPLER_FUZZ=ON; see README.md here).
#
# Each harness includes the util it drives (pdfpagecount.cc, pdftotext.cc, pdfregions.cc) with
# its main() renamed, so the util's own functions and option variables are what runs, and links
# the same sources and libraries as that util.

set(DOPPLER_FUZZ_REGRESSIONS ${CMAKE_CURRENT_SOURCE_DIR}/regressions)

function(doppler_add_fuzzer name)
  cmake_parse_arguments(F "" "" "SOURCES;LIBS;DEFINES" ${ARGN})
  add_executable(${name} ${F_SOURCES})
  # the build hides symbols by default; libFuzzer finds LLVMFuzzerInitialize by name (dlsym on
  # macOS), so the entry points must stay visible
  set_target_properties(${name} PROPERTIES CXX_VISIBILITY_PRESET default VISIBILITY_INLINES_HIDDEN OFF)
  target_include_directories(${name} PRIVATE ${CMAKE_CURRENT_SOURCE_DIR} ${CMAKE_SOURCE_DIR}/utils ${CMAKE_BINARY_DIR}/utils)
  target_link_libraries(${name} utils_common_lib ${F_LIBS})
  if(F_DEFINES)
    target_compile_definitions(${name} PRIVATE ${F_DEFINES})
  endif()
  if(DOPPLER_FUZZ_ENGINE STREQUAL "standalone")
    target_sources(${name} PRIVATE standalone_main.cc)
  else()
    separate_arguments(_engine UNIX_COMMAND "${DOPPLER_FUZZ_ENGINE}")
    target_link_options(${name} PRIVATE ${_engine})
  endif()
  # every minimized reproducer of fuzz/regressions/<name>/ runs once (libFuzzer: -runs=0 runs
  # the corpus given and stops; the standalone driver skips options)
  if(EXISTS ${DOPPLER_FUZZ_REGRESSIONS}/${name})
    add_test(NAME fuzz-regressions-${name} COMMAND ${name} -runs=0 ${DOPPLER_FUZZ_REGRESSIONS}/${name})
  endif()
endfunction()

set(_fonts Freetype::Freetype)
if(TARGET Fontconfig::Fontconfig)
  list(APPEND _fonts Fontconfig::Fontconfig)
endif()

doppler_add_fuzzer(pagecount_fuzzer SOURCES pagecount_fuzzer.cc)

doppler_add_fuzzer(pagefacts_basic_fuzzer SOURCES pagefacts_fuzzer.cc DEFINES DOPPLER_FUZZ_FACTS_LEVEL="basic")
doppler_add_fuzzer(pagefacts_full_fuzzer SOURCES pagefacts_fuzzer.cc DEFINES DOPPLER_FUZZ_FACTS_LEVEL="full")

doppler_add_fuzzer(pdftotext_layout_fuzzer
  SOURCES pdftotext_layout_fuzzer.cc ${CMAKE_SOURCE_DIR}/utils/TextWorker.cc ${CMAKE_SOURCE_DIR}/utils/FontRecovery.cc ${CMAKE_SOURCE_DIR}/utils/Type3FontRecovery.cc ${CMAKE_SOURCE_DIR}/utils/printencodings.cc
  LIBS ${_fonts})
add_dependencies(pdftotext_layout_fuzzer doppler_commit_header)

doppler_add_fuzzer(fontrecovery_fuzzer
  SOURCES fontrecovery_fuzzer.cc ${CMAKE_SOURCE_DIR}/utils/FontRecovery.cc ${CMAKE_SOURCE_DIR}/utils/Type3FontRecovery.cc
  LIBS ${_fonts})

if(HAVE_CAIRO)
  doppler_add_fuzzer(scancopy_fuzzer
    SOURCES scancopy_fuzzer.cc ${CMAKE_SOURCE_DIR}/utils/Confine.cc ${CMAKE_SOURCE_DIR}/poppler/CairoFontEngine.cc ${CMAKE_SOURCE_DIR}/poppler/CairoOutputDev.cc ${CMAKE_SOURCE_DIR}/poppler/CairoRescaleBox.cc
    LIBS ${CAIRO_LIBRARIES} ${_fonts})
  target_include_directories(scancopy_fuzzer SYSTEM PRIVATE ${CAIRO_INCLUDE_DIRS})
  target_compile_options(scancopy_fuzzer PRIVATE ${CAIRO_CFLAGS})
  if(LCMS2_FOUND)
    target_link_libraries(scancopy_fuzzer ${LCMS2_LIBRARIES})
    target_include_directories(scancopy_fuzzer SYSTEM PRIVATE ${LCMS2_INCLUDE_DIR})
  endif()
endif()
