#!/usr/bin/env python3
"""Extract the inline scripts from every Volt view and check they parse.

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
VIEWS_DIR = os.path.join(ROOT, 'src', 'opnsense', 'mvc', 'app', 'views', 'OPNsense', 'UnifiFrontend')
VIEW = os.path.join(VIEWS_DIR, 'index.volt')
COLLECTION = os.path.join(VIEWS_DIR, 'partials', 'collection.volt')
AREA_PAGES = ('Clients', 'Wifi', 'Networks', 'Devices', 'Events')

LANG_CALL = re.compile(r"\{\{\s*lang\._\(\s*(['\"])(.*?)\1\s*\)\s*\}\}")


def read(path):
    with open(path) as handle:
        return handle.read()


def view_files():
    found = []
    for base, _dirs, names in os.walk(VIEWS_DIR):
        for name in names:
            if name.endswith('.volt'):
                found.append(os.path.join(base, name))
    return sorted(found)


def inline_scripts(text):
    return re.findall(r'<script>(.*?)</script>', text, re.S)


def translate(script):
    """Replace Volt lang helpers with JS string literals."""
    def replacement(match):
        return '"' + match.group(2).replace('"', '\\"') + '"'
    return LANG_CALL.sub(replacement, script)


def node_check(script):
    node = shutil.which('node')
    if node is None:
        return None
    handle = tempfile.NamedTemporaryFile('w', suffix='.js', delete=False)
    try:
        handle.write(script)
        handle.close()
        return subprocess.run([node, '--check', handle.name],
                              capture_output=True, text=True)
    finally:
        os.unlink(handle.name)


class ViewTests(unittest.TestCase):
    def test_expected_views_exist(self):
        files = view_files()
        self.assertIn(VIEW, files)
        self.assertIn(COLLECTION, files)
        for area in AREA_PAGES:
            self.assertIn(os.path.join(VIEWS_DIR, area, 'index.volt'), files)

    def test_scripts_have_no_volt_syntax_left(self):
        for path in view_files():
            for script in inline_scripts(read(path)):
                translated = translate(script)
                self.assertNotIn('{{', translated, path)
                self.assertNotIn('{%', translated, path)

    def test_scripts_parse(self):
        for path in view_files():
            for script in inline_scripts(read(path)):
                result = node_check(translate(script))
                if result is None:
                    self.skipTest('node is not installed')
                self.assertEqual(result.returncode, 0,
                                 '%s: %s' % (path, result.stderr))

    def test_forms_are_rendered_with_ids_the_js_expects(self):
        text = read(VIEW)
        script = inline_scripts(text)[0]
        for form_id in ('frm_general', 'frm_console', 'frm_mcp'):
            self.assertIn("'id': '%s'" % form_id, text)
            self.assertIn(form_id, script)

    def test_volt_partials_are_balanced(self):
        for path in view_files():
            text = read(path)
            self.assertEqual(text.count('{#'), text.count('#}'), path)
            self.assertEqual(text.count('{{'), text.count('}}'), path)

    def test_marked_language_strings_are_translated(self):
        # Every label goes through lang._ so the page follows the GUI language.
        self.assertTrue(len(LANG_CALL.findall(read(VIEW))) > 10)
        self.assertTrue(len(LANG_CALL.findall(read(COLLECTION))) > 10)

    def test_every_page_mounts_the_shared_collection(self):
        # One copy of the object browser: the main page and every area page
        # include the partial instead of carrying their own grid.
        partial = 'OPNsense/UnifiFrontend/partials/collection'
        self.assertIn(partial, read(VIEW))
        for area in AREA_PAGES:
            text = read(os.path.join(VIEWS_DIR, area, 'index.volt'))
            self.assertIn(partial, text, area)
            self.assertIn("'autoload': '1'", text, area)
            self.assertIn("'resources': '", text, area)


if __name__ == '__main__':
    unittest.main(verbosity=2)
