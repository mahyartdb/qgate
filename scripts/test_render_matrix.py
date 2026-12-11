"""Tests for scripts/render-matrix.py. Run: python -m unittest scripts.test_render_matrix -v"""
import importlib.util
import textwrap
import unittest
from pathlib import Path

_HERE = Path(__file__).resolve().parent
_SPEC = importlib.util.spec_from_file_location("render_matrix", _HERE / "render-matrix.py")
render_matrix = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(render_matrix)


def parse(text):
    return render_matrix.parse(textwrap.dedent(text))


class ParseTest(unittest.TestCase):
    def test_inline_array(self):
        rows = parse('''\
            [[capability]]
            title = "A"
            tests = ["one", "two"]
        ''')
        self.assertEqual(rows[0]["tests"], ["one", "two"])

    def test_multiline_array_keeps_every_item(self):
        rows = parse('''\
            [[capability]]
            title = "A"
            tests = [
                "one",
                "two",
                "three",
            ]
            state = "absent"
        ''')
        self.assertEqual(rows[0]["tests"], ["one", "two", "three"])
        self.assertEqual(rows[0]["state"], "absent")

    def test_multiline_array_without_trailing_comma(self):
        rows = parse('''\
            [[capability]]
            title = "A"
            tests = [
                "one",
                "two"
            ]
        ''')
        self.assertEqual(rows[0]["tests"], ["one", "two"])

    def test_empty_multiline_array(self):
        rows = parse('''\
            [[capability]]
            title = "A"
            tests = [
            ]
        ''')
        self.assertEqual(rows[0]["tests"], [])

    def test_multiline_array_does_not_swallow_the_next_row(self):
        rows = parse('''\
            [[capability]]
            title = "A"
            tests = [
                "one",
            ]
            [[capability]]
            title = "B"
            tests = []
        ''')
        self.assertEqual([r["title"] for r in rows], ["A", "B"])

    def test_unclosed_array_is_an_error_not_a_silent_pass(self):
        with self.assertRaises(SystemExit):
            parse('''\
                [[capability]]
                title = "A"
                tests = [
                    "one",
            ''')

    def test_comments_and_blank_lines_are_ignored(self):
        rows = parse('''\
            # a comment

            [[capability]]
            title = "A"
            # another
            tests = []
        ''')
        self.assertEqual(len(rows), 1)


class RenderTest(unittest.TestCase):
    def test_a_row_naming_a_missing_test_is_refused(self):
        rows = [{"title": "A", "state": "tested-offline", "tests": ["not_a_real_test"]}]
        with self.assertRaises(SystemExit):
            render_matrix.render(rows, known={"real_test"})

    def test_a_row_at_tested_state_with_no_tests_is_refused(self):
        rows = [{"title": "A", "state": "tested-live", "tests": []}]
        with self.assertRaises(SystemExit):
            render_matrix.render(rows, known=set())

    def test_a_shipped_row_without_the_owner_commit_is_refused(self):
        rows = [{"title": "A", "state": "shipped", "tests": ["real_test"]}]
        with self.assertRaises(SystemExit):
            render_matrix.render(rows, known={"real_test"})

    def test_an_unknown_state_is_refused(self):
        rows = [{"title": "A", "state": "done", "tests": []}]
        with self.assertRaises(SystemExit):
            render_matrix.render(rows, known=set())

    def test_the_real_file_names_only_real_tests(self):
        rows = render_matrix.parse(render_matrix.SRC.read_text(encoding="utf-8"))
        self.assertTrue(rows)
        render_matrix.render(rows, render_matrix.known_tests())

    def test_the_committed_matrix_matches_what_the_file_renders(self):
        rows = render_matrix.parse(render_matrix.SRC.read_text(encoding="utf-8"))
        rendered = render_matrix.render(rows)
        self.assertEqual(rendered, render_matrix.OUT.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
