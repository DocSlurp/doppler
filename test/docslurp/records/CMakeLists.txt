# pdftotext -records (utils/DocRecords.h): the fixed-point numbers against printf and
# std::to_chars, and the command line. The converter side is docslurp/doppler-md/tests/records.rs.
add_executable(docslurp_records_fixed_digits fixed_digits_test.cc)
target_include_directories(docslurp_records_fixed_digits PRIVATE ${CMAKE_SOURCE_DIR}/utils)
add_test(NAME docslurp-records-fixed-digits COMMAND docslurp_records_fixed_digits)
docslurp_add_test(records-cli test_records_cli.py)
