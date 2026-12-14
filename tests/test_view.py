#!/usr/bin/env python3
"""Extract the inline script from index.volt and check it parses.

Run: python3 tests/test_view.py
"""

import os
import re
import shutil
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
VIEW = os.path.join(ROOT, 'src', 'opnsense', 'mvc', 'app', 'views', 'OPNsense', 'UnifiFrontend', 'index.volt')

LANG_CALL = re.compile(r"\{\{\s*lang\._\(\s*(['\"])(.*?)\1\s*\)\s*\}\}")


def view_text():
    with open(VIEW) as handle:
        return handle.read()


def inline_script(text):
    match = re.search(r'<script>(.*?)</script>', text, re.S)
    if not match:
        raise AssertionError('no inline script found')
    return match.group(1)


def translate(script):
    """Replace Volt lang helpers with JS string literals."""
    def replacement(match):
        return '"' + match.group(2).replace('"', '\\"') + '"'
    return LANG_CALL.sub(replacement, script)


class ViewTests(unittest.TestCase):
    def setUp(self):
        self.text = view_text()
        self.script = translate(inline_script(self.text))

    def test_script_has_no_volt_syntax_left(self):
        self.assertNotIn('{{', self.script)
        self.assertNotIn('{%', self.script)

    def test_script_parses(self):
        node = shutil.which('node')
        if node is None:
            self.skipTest('node is not installed')
        handle = tempfile.NamedTemporaryFile('w', suffix='.js', delete=False)
        try:
            handle.write(self.script)
            handle.close()
            result = subprocess.run([node, '--check', handle.name],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
        finally:
            os.unlink(handle.name)

    def test_forms_are_rendered_with_ids_the_js_expects(self):
        for form_id in ('frm_general', 'frm_console', 'frm_mcp'):
            self.assertIn("'id': '%s'" % form_id, self.text)
            self.assertIn(form_id, self.script)

    def test_volt_partials_are_balanced(self):
        self.assertEqual(self.text.count('{#'), self.text.count('#}'))
        self.assertEqual(self.text.count('{{'), self.text.count('}}'))

    def test_marked_language_strings_are_translated(self):
        # Every label goes through lang._ so the page follows the GUI language.
        self.assertTrue(len(LANG_CALL.findall(self.text)) > 10)


if __name__ == '__main__':
    unittest.main(verbosity=2)
