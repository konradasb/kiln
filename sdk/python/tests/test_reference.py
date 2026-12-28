import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import document


class ReferenceTests(unittest.TestCase):
    def test_the_page_is_up_to_date(self) -> None:
        written = "Run cargo xtask generate-sdk-reference"
        self.assertEqual(document.PAGE.read_text(), document.generate(), written)

    def test_each_link_has_a_target(self) -> None:
        page = document.generate()
        for name in re.findall(r"\]\(#([^)]+)\)", page):
            self.assertIn(f'<a name="{name}"></a>', page)


if __name__ == "__main__":
    unittest.main()
