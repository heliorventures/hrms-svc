"""Pure boundaries for the owned per-schema Liquibase checksum proof."""
from pathlib import Path
import sys
import unittest
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import verify_employee_controls_checksums as subject


class CurrentSourceChecksums(unittest.TestCase):
    def test_command_uses_exact_parameters_and_read_only_owned_database(self):
        target = dict(schema='controls_chain_1797775375489259100', tenant=str(uuid.uuid4()),
                      database='hrms_controls_migration_7c673aed04e6')
        directory = subject.WORKSPACE / '.codex-tmp' / 'fixture' / 'fullchain-test'
        command = subject.checksum_command(target, directory)
        jar = command.index('-jar')
        self.assertIn('-Dschema=' + target['schema'], command[:jar])
        self.assertIn('-DcompanyTenantId=' + target['tenant'], command[:jar])
        self.assertIn('calculate-checksum', command)
        self.assertIn('--changeset-id=0157-001-probation-applicability', command)
        self.assertIn('--changeset-author=kabipay-dev', command)
        self.assertIn('--changeset-path=' + subject.CHANGESET, command)
        self.assertIn('--default-schema-name=' + target['schema'], command)
        url = next(value for value in command if value.startswith('--url='))
        self.assertEqual(url, '--url=jdbc:postgresql://127.0.0.1:52735/' + target['database']
                         + '?sslmode=disable&options=-c%20default_transaction_read_only%3Don')
        self.assertNotIn('update', command)
        self.assertNotIn('clear-checksums', command)

    def test_only_one_complete_version_nine_checksum_is_accepted(self):
        checksum = '9:' + 'a' * 32
        self.assertEqual(subject.parse_checksum('banner\n' + checksum + '\n'), checksum)
        self.assertEqual(subject.parse_checksum('', 'banner\r\n' + checksum + '\r\n'), checksum)
        for text in ('8:' + 'a' * 32, '9:' + 'a' * 31, checksum + '\n' + checksum,
                     'not-a-checksum', 'prefix' + checksum):
            with self.subTest(text=text), self.assertRaises(AssertionError):
                subject.parse_checksum(text)

    def test_each_schema_matches_its_own_expected_checksum(self):
        left, right = '9:' + 'a' * 32, '9:' + 'b' * 32
        subject.validate_results([dict(liveChecksum=left, expectedChecksum=left),
                                  dict(liveChecksum=right, expectedChecksum=right)])
        with self.assertRaises(AssertionError):
            subject.validate_results([dict(liveChecksum=left, expectedChecksum=right)])
        with self.assertRaises(AssertionError):
            subject.validate_results([])

    def test_current_xml_hash_and_exact_input_hashes_are_required(self):
        inputs = {'original': 'a' * 64, 'witness': 'b' * 64}
        sources = {str(subject.XML): 'c' * 64}
        proof = dict(kind=subject.KIND, liquibaseVersion='4.28.0', inputs=inputs,
                     sourceFiles=sources, targets=[dict(liveChecksum='9:' + 'd' * 32,
                                                       expectedChecksum='9:' + 'd' * 32)])
        subject.validate_proof_contents(proof, inputs, sources)
        for changed in ({'inputs': {}}, {'sourceFiles': {}}, {'liquibaseVersion': 'other'},
                        {'kind': 'other'}, {'sourceFiles': {str(subject.XML): 'e' * 64}}):
            with self.subTest(changed=changed), self.assertRaises(AssertionError):
                subject.validate_proof_contents({**proof, **changed}, inputs, sources)


if __name__ == '__main__':
    unittest.main()
