"""Exact append-only transport attestation for one preserved synthetic snapshot."""
from copy import deepcopy
import hashlib
import json

KIND = 'owned-employee-controls-encoding-attestation-v1'
POINTERS = frozenset((
    '/employee/3/employment_type', '/employee/4/employment_type', '/employee/6/employment_type',
    '/probation_admission/5/employment_type', '/probation_admission/6/employment_type',
    '/probation_admission/7/employment_type', '/probation_policy_version/1/employment_types/1',
))


def snapshot_hash(snapshot):
    encoded = json.dumps(snapshot, sort_keys=True, ensure_ascii=False,
                         separators=(',', ':'), allow_nan=False).encode('utf-8')
    return hashlib.sha256(encoded).hexdigest()


def correct_snapshot(original, replacements):
    assert len(replacements) == 7
    assert {entry['pointer'] for entry in replacements} == POINTERS
    corrected = deepcopy(original)
    for entry in replacements:
        assert set(entry) == {'pointer', 'original', 'utf8'}
        old, new = entry['original'], entry['utf8']
        assert isinstance(old, str) and isinstance(new, str) and old != new
        assert old.encode('cp1252', 'strict').decode('utf-8', 'strict') == new
        cursor = corrected
        parts = entry['pointer'].lstrip('/').split('/')
        for part in parts[:-1]:
            cursor = cursor[int(part)] if isinstance(cursor, list) else cursor[part]
        key = int(parts[-1]) if isinstance(cursor, list) else parts[-1]
        assert cursor[key] == old, 'Replacement must match the full original string'
        cursor[key] = new
    return corrected


def validate_attestation(proof, receipt_bytes, original):
    assert proof['kind'] == KIND
    assert proof['controlsReceiptSha256'] == hashlib.sha256(receipt_bytes).hexdigest()
    assert proof['originalSnapshotSha256'] == snapshot_hash(original)
    corrected = correct_snapshot(original, proof['replacements'])
    assert proof['canonicalSnapshotSha256'] == snapshot_hash(corrected)
    return corrected
