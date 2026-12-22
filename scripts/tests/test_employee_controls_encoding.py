"""Only seven reviewed legacy transport strings may change in memory."""
from copy import deepcopy
import hashlib
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import employee_controls_encoding as subject


class EncodingAttestation(unittest.TestCase):
    def fixture(self):
        snapshot = dict(employee=[{'employment_type': 'unused'} for _ in range(7)],
                        probation_admission=[{'employment_type': 'unused'} for _ in range(8)],
                        probation_policy_version=[{}, {'employment_types': ['REGULAR', 'unused']}])
        replacements = []
        for pointer in subject.POINTERS:
            actual = 'Élan / élève'
            old = actual.encode('utf-8').decode('cp1252')
            parts = pointer.strip('/').split('/')
            cursor = snapshot
            for part in parts[:-1]:
                cursor = cursor[int(part)] if isinstance(cursor, list) else cursor[part]
            cursor[int(parts[-1]) if isinstance(cursor, list) else parts[-1]] = old
            replacements.append(dict(pointer=pointer, original=old, utf8=actual))
        return snapshot, replacements

    def test_exact_seven_reversible_replacements_preserve_every_other_value(self):
        original, replacements = self.fixture()
        before = deepcopy(original)
        corrected = subject.correct_snapshot(original, replacements)
        self.assertEqual(original, before)
        self.assertNotEqual(corrected, original)
        self.assertEqual(corrected['employee'][0], original['employee'][0])
        self.assertEqual(corrected['employee'][3]['employment_type'], 'Élan / élève')
        for bad in (replacements[:-1], replacements + [replacements[0]],
                    [{**replacements[0], 'pointer': '/employee/0/employment_type'}, *replacements[1:]],
                    [{**replacements[0], 'original': 'not the original'}, *replacements[1:]],
                    [{**replacements[0], 'utf8': 'unrelated'}, *replacements[1:]]):
            with self.subTest(bad=bad), self.assertRaises((AssertionError, UnicodeError)):
                subject.correct_snapshot(original, bad)

    def test_receipt_and_both_full_snapshot_hashes_bind_the_correction(self):
        original, replacements = self.fixture()
        receipt = b'immutable reviewed receipt bytes'
        corrected = subject.correct_snapshot(original, replacements)
        proof = dict(kind=subject.KIND, controlsReceiptSha256=hashlib.sha256(receipt).hexdigest(),
                     originalSnapshotSha256=subject.snapshot_hash(original),
                     canonicalSnapshotSha256=subject.snapshot_hash(corrected), replacements=replacements)
        self.assertEqual(subject.validate_attestation(proof, receipt, original), corrected)
        for key in ('controlsReceiptSha256', 'originalSnapshotSha256', 'canonicalSnapshotSha256'):
            with self.subTest(key=key), self.assertRaises(AssertionError):
                subject.validate_attestation({**proof, key: '0' * 64}, receipt, original)
        changed = deepcopy(original)
        changed['employee'][0]['employment_type'] = 'changed unrelated business fact'
        with self.assertRaises(AssertionError):
            subject.validate_attestation(proof, receipt, changed)


if __name__ == '__main__':
    unittest.main()
