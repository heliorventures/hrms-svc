"""Pure controls-continuation guards; never opens PostgreSQL."""
import hashlib
from copy import deepcopy
from pathlib import Path
import sys
import unittest
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import prepare_employee_controls_owned as subject


class ControlsContinuation(unittest.TestCase):
    def records(self):
        fixture_id = '7c673aed04e640249d68b0202e0cd96a'
        root = subject.WORKSPACE / '.codex-tmp' / ('controls-fixture-' + fixture_id)
        manifest_path = root / 'manifest.json'
        target_path = root / subject.TARGET_DIRECTORY / 'receipt.json'
        original_path = target_path.parent / 'probation-admission.json'
        witness_directory = 'fullchain-' + uuid.uuid4().hex
        witness_path = root / witness_directory / 'probation-admission.json'
        manifest = dict(kind='owned-local-controls-fixture-v1', fixtureId=fixture_id,
                        host='127.0.0.1', port=52735, user='controls_fixture', root=str(root),
                        data=str(root / 'data'), databases={'migration': 'hrms_controls_migration_' + fixture_id[:12]})
        def chain(path):
            return dict(kind='owned-controls-fullchain-v1', domain='migration',
                        database=manifest['databases']['migration'], sourceManifest=str(manifest_path),
                        directory=str(path.parent), schema='controls_chain_' + str(uuid.uuid4().int)[:19],
                        tenant=str(uuid.uuid4()), tenantReceipts=313, migrationReceiptSha256='a' * 64)
        target, witness_target = chain(target_path), chain(witness_path.parent / 'receipt.json')
        def native(path, directory, chain):
            return dict(kind='owned-probation-admission-native-v1', sourceManifest=str(manifest_path),
                        targetReceipt=str(path), targetMigrationSha256=chain['migrationReceiptSha256'],
                        runtimeRole='probation_admission_native_' + directory.removeprefix('fullchain-')[:16],
                        **{key: str(uuid.uuid4()) for key in subject.NATIVE_IDS})
        original = native(target_path, subject.TARGET_DIRECTORY, target)
        witness = native(witness_path.parent / 'receipt.json', witness_directory, witness_target)
        return [manifest_path, target_path, original_path, witness_path,
                manifest, target, original, witness_target, witness]

    def test_exact_owned_target_and_read_only_witness_are_distinct(self):
        records = self.records()
        subject.validate_records(*records)
        for index, change in ((4, {'port': 5432}), (4, {'host': 'localhost'}),
                              (5, {'tenant': records[7]['tenant']}), (5, {'schema': 'public'}),
                              (5, {'tenantReceipts': 312}), (6, {'runtimeRole': 'controls_fixture'}),
                              (8, {'targetMigrationSha256': 'wrong'})):
            changed = deepcopy(records)
            changed[index].update(change)
            with self.subTest(index=index, change=change), self.assertRaises((AssertionError, ValueError)):
                subject.validate_records(*changed)

    def test_other_receipt_directory_and_identity_alias_are_refused(self):
        records = self.records()
        for index in (1, 2, 3):
            changed = deepcopy(records)
            changed[index] = changed[index].parent.parent / ('fullchain-' + uuid.uuid4().hex) / changed[index].name
            with self.subTest(index=index), self.assertRaises(AssertionError):
                subject.validate_records(*changed)
        records[6]['writer'] = records[6]['admin']
        with self.assertRaises(AssertionError):
            subject.validate_records(*records)

    def test_only_explicit_bound_green_uuid_attempt_can_be_a_witness(self):
        records = self.records()
        witness_path, witness = records[3], records[8]
        attempt = str(uuid.uuid4())
        path = witness_path.parent / ('probation-admission-attempt-' + attempt + '.json')
        artifact = dict(kind='owned-probation-admission-acceptance-v1', attemptId=attempt,
                        result='GREEN', fixture=str(witness_path), fixtureSha256='b' * 64,
                        target={'migrationReceiptSha256': witness['targetMigrationSha256']})
        subject.validate_witness_attempt(path, witness_path, witness, artifact, 'b' * 64)
        for change in ({'result': 'FAILED'}, {'attemptId': str(uuid.uuid4())},
                       {'fixtureSha256': 'c' * 64}, {'fixture': str(records[2])}):
            with self.subTest(change=change), self.assertRaises(AssertionError):
                subject.validate_witness_attempt(path, witness_path, witness, {**artifact, **change}, 'b' * 64)
        with self.assertRaises(AssertionError):
            subject.validate_witness_attempt(path.parent / 'probation-admission-acceptance.json',
                                             witness_path, witness, artifact, 'b' * 64)
    def test_attestation_binds_actual_bytes_and_only_the_exact_newline_difference(self):
        original = b'BEGIN;\n-- reviewed\nCOMMIT;\n'
        expected = hashlib.sha256(original).hexdigest()
        unchanged = subject.attest_seed(original, expected)
        self.assertEqual(unchanged['actualSha256'], expected)
        self.assertEqual(unchanged['normalizedSha256'], expected)
        translated = original.replace(b'\n', b'\r\n')
        proof = subject.attest_seed(translated, expected)
        self.assertEqual(proof['actualSha256'], hashlib.sha256(translated).hexdigest())
        self.assertEqual(proof['normalizedSha256'], expected)
        self.assertNotEqual(proof['actualSha256'], expected)
        for changed in (translated + b'-- extra', translated.replace(b'reviewed', b'changed'), b'BEGIN;\rCOMMIT;'):
            with self.subTest(changed=changed), self.assertRaises(AssertionError):
                subject.attest_seed(changed, expected)

    def test_bad_hash_encoding_is_not_a_normalization_exception(self):
        for digest in ('', 'g' * 64, '0' * 63):
            with self.subTest(digest=digest), self.assertRaises(AssertionError):
                subject.attest_seed(b'BEGIN;\r\n', digest)

    def test_witness_snapshot_fixes_read_only_transaction_timezone(self):
        sql = subject.witness_snapshot_sql('controls_chain_1797775375489259100')
        self.assertTrue(sql.startswith("BEGIN READ ONLY;SET LOCAL TIME ZONE 'Asia/Calcutta';"))
        self.assertTrue(sql.endswith(';COMMIT;'))
        self.assertEqual(sql.count('jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text)'), 10)
        self.assertNotIn('AT TIME ZONE', sql)
        self.assertNotIn('jsonb_strip_nulls', sql)

    def test_new_controls_seed_is_exact_bytes_and_cannot_overwrite_evidence(self):
        directory = subject.WORKSPACE / '.codex-tmp' / ('pure-controls-' + uuid.uuid4().hex)
        directory.mkdir()
        path = directory / 'employee-controls-seed.sql'
        try:
            source = 'BEGIN;\n-- synthetic-only\nCOMMIT;\n'
            digest = subject.write_new_seed(path, source)
            self.assertEqual(path.read_bytes(), source.encode('utf-8'))
            self.assertEqual(digest, hashlib.sha256(source.encode('utf-8')).hexdigest())
            with self.assertRaises(FileExistsError):
                subject.write_new_seed(path, 'replacement')
            self.assertEqual(path.read_bytes(), source.encode('utf-8'))
        finally:
            if path.exists():
                path.unlink()
            directory.rmdir()

    def test_runtime_deletes_only_mutable_assignment_and_session_tables(self):
        rights, deletions = subject.runtime_contract()
        self.assertEqual(set(deletions), {'user_role', 'role_permission', 'permission_scope', 'user_session'})
        for table in ('employee_code_audit', 'tenant_role_audit', 'probation_admission', 'probation_admission_review'):
            self.assertNotIn('update', rights[table])
            self.assertNotIn(table, deletions)
        self.assertEqual(rights['user_session']['select'], ['user_id'])
        self.assertNotIn('token_hash', rights['user_session']['select'])
        self.assertNotIn('insert', rights['permission'])
        self.assertIn('module_id', rights['permission']['select'])
        self.assertIn('created_at', rights['role_permission']['select'])
        self.assertIn('id', rights['role']['update'])
        self.assertIn('prefix', rights['employee_code_policy']['update'])
        self.assertIn('revision', rights['tenant_role_revision']['update'])
        self.assertIn('subject_employee_id', rights['management_assignment']['select'])
        self.assertNotIn('insert', rights['management_assignment'])

    def test_source_only_setup_review_binds_every_input_and_has_exact_sql_hash(self):
        records = self.records()
        target, original = records[5:7]
        pins = {records[1]: 'a' * 64, records[3]: 'b' * 64}
        modules = {key: str(uuid.uuid4()) for key in ('EMPLOYEE', 'PAYROLL')}
        ids = {key: str(uuid.uuid4()) for key in subject.NEW_IDS}
        role = 'employee_controls_native_bc6f8c5d15164ab0'
        review, sql = subject.setup_review(target, original, pins, modules, ids, role)
        self.assertEqual(review['sqlSha256'], hashlib.sha256(sql.encode('utf-8')).hexdigest())
        self.assertEqual(review['ids'], ids)
        self.assertEqual(review['modules'], modules)
        self.assertEqual(review['pinnedFiles'], {str(key): value for key, value in pins.items()})
        self.assertEqual(review['runtimeContract'], subject.runtime_contract()[0])
        for changed in ({'EMPLOYEE': modules['EMPLOYEE']}, {'EMPLOYEE': modules['EMPLOYEE'], 'PAYROLL': modules['EMPLOYEE']}):
            with self.subTest(changed=changed), self.assertRaises(AssertionError):
                subject.setup_review(target, original, pins, changed, ids, role)

    def test_fixture_setup_is_additive_and_has_no_business_evidence_insert(self):
        import uuid
        ids = {key: str(uuid.uuid4()) for key in subject.NEW_IDS}
        sql = subject.seed_sql('controls_chain_1797629311708229100', str(uuid.uuid4()),
                               str(uuid.uuid4()), str(uuid.uuid4()), ids,
                               'employee_controls_native_0123456789abcdef',
                               'hrms_controls_migration_7c673aed04e6')
        for table in ('employee', 'probation_policy_version', 'probation_admission', 'employee_code_policy',
                      'employee_code_audit', 'tenant_role_audit'):
            self.assertNotIn('INSERT INTO ' + table + '(', sql)
        for forbidden in ('\nUPDATE ', 'DELETE FROM', 'TRUNCATE', 'GRANT ALL', 'GRANT SELECT ON'):
            self.assertNotIn(forbidden, sql)
        self.assertIn('NOINHERIT NOREPLICATION NOBYPASSRLS', sql)
        self.assertIn("'employee','code_configure','ALL'", sql)


if __name__ == '__main__':
    unittest.main()
