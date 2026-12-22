"""Owned psql must exchange strict UTF-8 independently of Windows defaults."""
import os
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from owned_controls_fixture import ControlsFixture


class FixtureEncoding(unittest.TestCase):
    def fixture(self):
        fixture = object.__new__(ControlsFixture)
        fixture.args = ['explicit-owned-psql']
        return fixture

    def test_input_stdout_and_stderr_roundtrip_actual_unicode_bytes(self):
        text = 'Élan / élève'
        before = dict(os.environ)
        def process(args, **kwargs):
            self.assertEqual(args, ['explicit-owned-psql'])
            encoding = kwargs.get('encoding', 'cp1252')
            errors = kwargs.get('errors', 'strict')
            # Model UTF-8 PostgreSQL output bytes, and verify input bytes in the
            # explicitly requested encoding rather than return a canned string.
            input_bytes = kwargs['input'].encode(encoding, errors)
            self.assertEqual(input_bytes.decode('utf-8'), text)
            self.assertEqual(kwargs['env']['PGCLIENTENCODING'], 'UTF8')
            return subprocess.CompletedProcess(args, 0, text.encode('utf-8').decode(encoding, errors),
                                               text.encode('utf-8').decode(encoding, errors))
        with patch('owned_controls_fixture.subprocess.run', side_effect=process) as run:
            result = self.fixture().execute(text)
        self.assertEqual(result.stdout, text)
        self.assertEqual(result.stderr, text)
        self.assertEqual(run.call_args.kwargs['encoding'], 'utf-8')
        self.assertEqual(run.call_args.kwargs['errors'], 'strict')
        self.assertEqual(dict(os.environ), before)

    def test_invalid_output_bytes_fail_instead_of_being_replaced(self):
        def process(args, **kwargs):
            b'\xff'.decode(kwargs.get('encoding', 'cp1252'), kwargs.get('errors', 'strict'))
            return subprocess.CompletedProcess(args, 0, '', '')
        with patch('owned_controls_fixture.subprocess.run', side_effect=process):
            with self.assertRaises(UnicodeDecodeError):
                self.fixture().execute('SELECT 1')


if __name__ == '__main__':
    unittest.main()
