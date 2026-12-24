"""Tests of the LVGL configuration header check."""
from pathlib import Path
import subprocess
import unittest
from unittest import mock

from check_lvgl_header import CORE_SOURCE, core_header, main


def package(name, source, directory):
    return {'name': name, 'source': source, 'manifest_path': f'{directory}/Cargo.toml'}


class CoreHeader(unittest.TestCase):
    GRAPHICS = package('xila-graphics', CORE_SOURCE + 'a' * 40, '/core/graphics')

    def test_the_header_is_beside_the_locked_graphics_manifest(self):
        others = [package('xila-graphics', None, '/local'),
                  package('xila', CORE_SOURCE + 'a' * 40, '/core')]
        self.assertEqual(core_header({'packages': [*others, self.GRAPHICS]}),
                         Path('/core/graphics/include/lv_conf.h'))

    def test_a_missing_or_duplicate_core_is_refused(self):
        for packages in ([], [self.GRAPHICS] * 2):
            with self.subTest(count=len(packages)), self.assertRaisesRegex(SystemExit, 'override'):
                core_header({'packages': packages})

    def test_a_cargo_failure_names_the_override(self):
        failure = subprocess.CalledProcessError(101, 'cargo')
        with mock.patch('subprocess.run', side_effect=failure):
            with self.assertRaisesRegex(SystemExit, 'override'):
                main([])


if __name__ == '__main__':
    unittest.main()
