"""Pure owned-fixture identity regressions; no PostgreSQL process or connection."""
import hashlib
import json
from pathlib import Path
import sys
import uuid
import unittest
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
from owned_controls_fixture import ControlsFixture


class OwnedFixtureGuardTests(unittest.TestCase):
    def setUp(self):
        self.fixture_id = uuid.uuid4().hex
        base = SCRIPTS.parents[1] / '.codex-tmp'
        base.mkdir(exist_ok=True)
        self.root = base / ('controls-fixture-' + self.fixture_id)
        if self.root.exists():
            self.skipTest('reserved synthetic test root already exists')
        self.root.mkdir()
        (self.root / 'data').mkdir()
        self.receipt = self.root / 'reviewed.json'
        self.receipt.write_text('{}', encoding='utf-8')
        self.manifest = {'kind':'owned-local-controls-fixture-v1','fixtureId':self.fixture_id,
            'root':str(self.root),'data':str(self.root / 'data'),'host':'127.0.0.1',
            'port':52735,'user':'controls_fixture',
            'databases':{'payroll':'hrms_controls_payroll_' + self.fixture_id[:12]}}
        self.path = self.root / 'manifest.json'

    def tearDown(self):
        if not hasattr(self, 'root') or not self.root.exists():
            return
        for item in self.root.iterdir():
            if item.is_dir(): item.rmdir()
            else: item.unlink()
        self.root.rmdir()

    def write(self):
        self.path.write_text(json.dumps(self.manifest), encoding='utf-8')

    def success(self, sql):
        if sql == 'SHOW data_directory':
            return str(self.root / 'data')
        return f"{self.manifest['databases']['payroll']}|controls_fixture|127.0.0.1|52735"

    def test_rejects_different_live_directory_before_fixture_is_returned(self):
        self.write()
        with patch.object(ControlsFixture, 'success', side_effect=lambda sql: str(self.root) if sql == 'SHOW data_directory' else self.success(sql)):
            with self.assertRaisesRegex(AssertionError, 'connected server data directory'):
                ControlsFixture(self.path, 'payroll')

    def test_payment_receipt_hash_and_verifier_are_required(self):
        self.manifest.update(purpose='payment-review-fresh-v1', reviewedSourceReceipt=str(self.receipt),
            reviewedSourceReceiptSha256=hashlib.sha256(self.receipt.read_bytes()).hexdigest())
        self.write()
        with patch.object(ControlsFixture, 'success', side_effect=self.success), patch('owned_controls_fixture.subprocess.run') as verify:
            ControlsFixture(self.path, 'payroll')
            verify.assert_called_once()
            self.receipt.write_text('{"changed":true}', encoding='utf-8')
            with self.assertRaisesRegex(AssertionError, 'source receipt changed'):
                ControlsFixture(self.path, 'payroll')
            verify.assert_called_once()

    def test_legacy_owned_manifest_without_payment_purpose_still_validates(self):
        self.write()
        with patch.object(ControlsFixture, 'success', side_effect=self.success), patch('owned_controls_fixture.subprocess.run') as verify:
            ControlsFixture(self.path, 'payroll')
            verify.assert_not_called()


if __name__ == '__main__':
    unittest.main()
