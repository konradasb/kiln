"""Runs the test of this directory, as one program that contains the service and the SDK."""

import sys
import unittest

import test_code_sandbox

if __name__ == "__main__":
    # An argument selects the tests whose names contain it.
    loader = unittest.TestLoader()
    loader.testNamePatterns = [f"*{pattern}*" for pattern in sys.argv[1:]] or None
    tests = loader.loadTestsFromModule(test_code_sandbox)
    result = unittest.TextTestRunner(verbosity=2).run(tests)
    # `lab/test-scripts/run-tests.sh` reads this line.
    if result.wasSuccessful():
        print(f"test result: ok. {result.testsRun} passed")
    sys.exit(not result.wasSuccessful())
