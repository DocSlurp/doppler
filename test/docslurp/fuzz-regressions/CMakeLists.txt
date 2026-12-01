# Minimized reproducers of fuzz/regressions/, replayed through the utils of the normal build.
docslurp_add_test(fuzz-regressions test_fuzz_regressions.py)
set_tests_properties(docslurp-fuzz-regressions PROPERTIES SKIP_RETURN_CODE 77 TIMEOUT 600)
