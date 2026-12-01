include(FindGettext)
include(FindIntl)

set(common_srcs
  parseargs.cc
  Win32Console.cc
  parseargs.h
  Win32Console.h
)
add_library(utils_common_lib STATIC ${common_srcs})
target_link_libraries(utils_common_lib PUBLIC poppler)

set(common_libs
  utils_common_lib
)

# DOPPLER_COMMIT (doppler_commit.h) for the page facts run line, refreshed on every build
add_custom_target(doppler_commit_header
  COMMAND ${CMAKE_COMMAND} -DSRC=${CMAKE_SOURCE_DIR} -DOUT=${CMAKE_CURRENT_BINARY_DIR}/doppler_commit.h -P ${CMAKE_CURRENT_SOURCE_DIR}/doppler_commit.cmake
  BYPRODUCTS ${CMAKE_CURRENT_BINARY_DIR}/doppler_commit.h
  VERBATIM)

# pdftoppm
set(pdftoppm_SOURCES
  pdftoppm.cc
  sanitychecks.cc
  numberofcharacters.h
  sanitychecks.h
)
add_executable(pdftoppm ${pdftoppm_SOURCES})
target_link_libraries(pdftoppm ${common_libs})
if(LCMS2_FOUND)
  target_link_libraries(pdftoppm ${LCMS2_LIBRARIES})
  target_include_directories(pdftoppm SYSTEM PRIVATE ${LCMS2_INCLUDE_DIR})
endif()
install(TARGETS pdftoppm DESTINATION bin)
install(FILES pdftoppm.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

if (HAVE_CAIRO)
  # pdftocairo
  set(pdftocairo_SOURCES
    pdftocairo.cc
    pdftocairo-win32.cc
    ${CMAKE_SOURCE_DIR}/poppler/CairoFontEngine.cc
    ${CMAKE_SOURCE_DIR}/poppler/CairoOutputDev.cc
    ${CMAKE_SOURCE_DIR}/poppler/CairoRescaleBox.cc
    ${CMAKE_SOURCE_DIR}/poppler/CairoFontEngine.h
    ${CMAKE_SOURCE_DIR}/poppler/CairoOutputDev.h
    ${CMAKE_SOURCE_DIR}/poppler/CairoRescaleBox.h
    pdftocairo-win32.h
    numberofcharacters.h
  )
  include_directories(
    ${CMAKE_CURRENT_SOURCE_DIR}
    ${CMAKE_CURRENT_BINARY_DIR}
  )
  add_definitions(${CAIRO_CFLAGS})
  add_executable(pdftocairo ${pdftocairo_SOURCES})
  target_link_libraries(pdftocairo ${CAIRO_LIBRARIES} Freetype::Freetype ${common_libs})
  target_include_directories(pdftocairo SYSTEM PRIVATE ${CAIRO_INCLUDE_DIRS})
  if(LCMS2_FOUND)
    target_link_libraries(pdftocairo ${LCMS2_LIBRARIES})
    target_include_directories(pdftocairo SYSTEM PRIVATE ${LCMS2_INCLUDE_DIR})
  endif()
  install(TARGETS pdftocairo DESTINATION bin)
  install(FILES pdftocairo.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

  # pdfregions (DocSlurp): renders page regions as RGB (Splash) or SVG (cairo)
  set(pdfregions_SOURCES
    pdfregions.cc
    Confine.cc
    ${CMAKE_SOURCE_DIR}/poppler/CairoFontEngine.cc
    ${CMAKE_SOURCE_DIR}/poppler/CairoOutputDev.cc
    ${CMAKE_SOURCE_DIR}/poppler/CairoRescaleBox.cc
  )
  add_executable(pdfregions ${pdfregions_SOURCES})
  target_link_libraries(pdfregions ${CAIRO_LIBRARIES} Freetype::Freetype ${common_libs})
  if(TARGET Fontconfig::Fontconfig)
    target_link_libraries(pdfregions Fontconfig::Fontconfig)
  endif()
  target_include_directories(pdfregions SYSTEM PRIVATE ${CAIRO_INCLUDE_DIRS})
  if(LCMS2_FOUND)
    target_link_libraries(pdfregions ${LCMS2_LIBRARIES})
    target_include_directories(pdfregions SYSTEM PRIVATE ${LCMS2_INCLUDE_DIR})
  endif()
  install(TARGETS pdfregions DESTINATION bin)
  install(FILES pdfregions.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)
endif ()

# pdfdetach
set(pdfdetach_SOURCES
  pdfdetach.cc
)
add_executable(pdfdetach ${pdfdetach_SOURCES})
target_link_libraries(pdfdetach ${common_libs})
install(TARGETS pdfdetach DESTINATION bin)
install(FILES pdfdetach.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdfdetach
set(pdfattach_SOURCES
  pdfattach.cc
)
add_executable(pdfattach ${pdfattach_SOURCES})
target_link_libraries(pdfattach ${common_libs})
install(TARGETS pdfattach DESTINATION bin)
install(FILES pdfattach.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdffonts
set(pdffonts_SOURCES
  pdffonts.cc
)
add_executable(pdffonts ${pdffonts_SOURCES})
target_link_libraries(pdffonts ${common_libs})
install(TARGETS pdffonts DESTINATION bin)
install(FILES pdffonts.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdfimages
set(pdfimages_SOURCES
  pdfimages.cc
  ImageOutputDev.cc
  ImageOutputDev.h
)
add_executable(pdfimages ${pdfimages_SOURCES})
target_link_libraries(pdfimages ${common_libs})
install(TARGETS pdfimages DESTINATION bin)
install(FILES pdfimages.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdfpagecount
set(pdfpagecount_SOURCES
  pdfpagecount.cc
)
add_executable(pdfpagecount ${pdfpagecount_SOURCES})
target_link_libraries(pdfpagecount ${common_libs})
install(TARGETS pdfpagecount DESTINATION bin)
install(FILES pdfpagecount.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdfpagefacts (DocSlurp): page facts as JSON lines, without text output
set(pdfpagefacts_SOURCES
  pdfpagefacts.cc
  Confine.cc
)
add_executable(pdfpagefacts ${pdfpagefacts_SOURCES})
target_link_libraries(pdfpagefacts ${common_libs})
if(TARGET Fontconfig::Fontconfig)
  target_link_libraries(pdfpagefacts Fontconfig::Fontconfig)
endif()
add_dependencies(pdfpagefacts doppler_commit_header)
target_include_directories(pdfpagefacts PRIVATE ${CMAKE_CURRENT_BINARY_DIR})
install(TARGETS pdfpagefacts DESTINATION bin)
install(FILES pdfpagefacts.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdfinfo
set(pdfinfo_SOURCES
  pdfinfo.cc printencodings.cc
  printencodings.h
)
add_executable(pdfinfo ${pdfinfo_SOURCES})
target_link_libraries(pdfinfo ${common_libs})
install(TARGETS pdfinfo DESTINATION bin)
install(FILES pdfinfo.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

if (GETTEXT_FOUND AND Intl_FOUND AND ENABLE_SIGNATURES)
  add_definitions(-DHAVE_GETTEXT)
  add_definitions(-DCMAKE_INSTALL_LOCALEDIR="${CMAKE_INSTALL_PREFIX}/${CMAKE_INSTALL_LOCALEDIR}")
  add_subdirectory("${CMAKE_CURRENT_SOURCE_DIR}/po")
endif ()

if (ENABLE_SIGNATURES)
  # pdfsig
  set(pdfsig_SOURCES
    pdfsig.cc
  )
  add_executable(pdfsig ${pdfsig_SOURCES})
  target_link_libraries(pdfsig ${common_libs})
  if (ENABLE_NSS3)
    target_include_directories(pdfsig SYSTEM PRIVATE ${NSS3_INCLUDE_DIRS})
  endif()
  if (Intl_FOUND)
    target_link_libraries(pdfsig Intl::Intl)
  endif ()
  install(TARGETS pdfsig DESTINATION bin)
  install(FILES pdfsig.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)
endif ()

# pdftops
set(pdftops_SOURCES
  pdftops.cc
  sanitychecks.cc
  sanitychecks.h
)
add_executable(pdftops ${pdftops_SOURCES})
target_link_libraries(pdftops ${common_libs})
if(LCMS2_FOUND)
  target_link_libraries(pdftops ${LCMS2_LIBRARIES})
  target_include_directories(pdftops SYSTEM PRIVATE ${LCMS2_INCLUDE_DIR})
endif()
install(TARGETS pdftops DESTINATION bin)
install(FILES pdftops.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdftotext
set(pdftotext_SOURCES
  pdftotext.cc TextWorker.cc FontRecovery.cc Type3FontRecovery.cc printencodings.cc
  numberofcharacters.h
  printencodings.h
)
add_executable(pdftotext ${pdftotext_SOURCES})
target_link_libraries(pdftotext ${common_libs} Freetype::Freetype)
if(TARGET Fontconfig::Fontconfig)
  target_link_libraries(pdftotext Fontconfig::Fontconfig)
endif()
add_dependencies(pdftotext doppler_commit_header)
target_include_directories(pdftotext PRIVATE ${CMAKE_CURRENT_BINARY_DIR})
install(TARGETS pdftotext DESTINATION bin)
install(FILES pdftotext.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdftohtml
set(pdftohtml_SOURCES
  InMemoryFile.cc
  pdftohtml.cc
  HtmlFonts.cc
  HtmlLinks.cc
  HtmlOutputDev.cc
  HtmlFonts.h
  HtmlLinks.h
  HtmlOutputDev.h
  HtmlUtils.h
  InMemoryFile.h
)
add_executable(pdftohtml ${pdftohtml_SOURCES})
target_link_libraries(pdftohtml ${common_libs})
install(TARGETS pdftohtml DESTINATION bin)
install(FILES pdftohtml.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdfseparate
set(pdfseparate_SOURCES
  pdfseparate.cc
)
add_executable(pdfseparate ${pdfseparate_SOURCES})
target_link_libraries(pdfseparate ${common_libs})
install(TARGETS pdfseparate DESTINATION bin)
install(FILES pdfseparate.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)

# pdfunite
set(pdfunite_SOURCES
  pdfunite.cc
)
add_executable(pdfunite ${pdfunite_SOURCES})
target_link_libraries(pdfunite ${common_libs})
install(TARGETS pdfunite DESTINATION bin)
install(FILES pdfunite.1 DESTINATION ${CMAKE_INSTALL_MANDIR}/man1)
