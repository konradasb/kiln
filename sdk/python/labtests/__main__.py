"""Runs the tests of this directory, as one program that has all of the package in it."""

import sys
import unittest

import test_guide
import test_vms

if __name__ == "__main__":
    # A name chooses the tests that have it in theirs.
    loader = unittest.TestLoader()
    loader.testNamePatterns = [f"*{pattern}*" for pattern in sys.argv[1:]] or None
    modules = (test_vms, test_guide)
    tests = unittest.TestSuite(loader.loadTestsFromModule(module) for module in modules)
    result = unittest.TextTestRunner(verbosity=2).run(tests)
    # As Rust's test programs say it.
    if result.wasSuccessful():
        print(f"test result: ok. {result.testsRun} passed")
    sys.exit(not result.wasSuccessful())
