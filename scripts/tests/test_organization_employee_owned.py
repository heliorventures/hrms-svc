"""Pure receipt/contract regressions. Never opens a database or service."""
import hashlib
from pathlib import Path
import sys
import subprocess
import unittest
from unittest.mock import Mock, patch
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import prepare_organization_employee_owned as subject


class EmployeeOwnedGuard(unittest.TestCase):
    def setUp(self):
        exact = subject.WORKSPACE / '.codex-tmp' / ('controls-fixture-' + uuid.uuid4().hex)
        self.records = {}
        self.root = exact
        self.fixture_id = exact.name.removeprefix('controls-fixture-')
        self.manifest_path = exact / 'manifest.json'
        self.manifest = {'kind': 'owned-local-controls-fixture-v1', 'fixtureId': self.fixture_id,
                         'host': '127.0.0.1', 'port': 52735, 'user': 'controls_fixture',
                         'root': str(exact), 'data': str(exact / 'data'),
                         'databases': {'migration': 'hrms_controls_migration_' + self.fixture_id[:12]}}
        self.write(self.manifest_path, self.manifest)
        self.paths = []
        for _ in range(2):
            directory = exact / ('fullchain-' + uuid.uuid4().hex)
            record = {'kind': 'owned-controls-fullchain-v1', 'sourceManifest': str(self.manifest_path),
                      'domain': 'migration', 'database': self.manifest['databases']['migration'],
                      'schema': 'controls_chain_' + str(uuid.uuid4().int)[:19], 'tenant': str(uuid.uuid4()),
                      'tenantReceipts': 313, 'migrationReceiptSha256': hashlib.sha256(b'pure fake chain').hexdigest(),
                      'directory': str(directory)}
            path = directory / 'receipt.json'
            self.write(path, record)
            self.paths.append(path)

    def write(self, path, record):
        self.records[path] = record

    def load(self):
        records = [self.records[path] for path in (self.manifest_path, *self.paths)]
        subject.validate_inputs(self.manifest_path, *self.paths, *records)
        return (self.manifest_path, *self.paths, *records)

    def test_accepts_only_exact_distinct_new_fullchain_receipts(self):
        result = self.load()
        self.assertEqual(result[3], self.manifest)
        self.assertNotEqual(result[4]['tenant'], result[5]['tenant'])

    def test_count_is_bound_to_both_final_receipts_without_a_312_constant(self):
        for path in self.paths:
            self.records[path]['tenantReceipts'] = 314
        self.assertEqual(self.load()[4]['tenantReceipts'], 314)
        self.records[self.paths[1]]['tenantReceipts'] = 313
        with self.assertRaises(AssertionError):
            self.load()

    def test_refuses_foreign_db_schema_tenant_digest_and_old_chain(self):
        original = self.records[self.paths[1]]
        for change in ({'database': 'postgres'}, {'domain': 'payroll'}, {'schema': 'public'},
                       {'tenant': str(uuid.UUID(int=0))}, {'tenantReceipts': 310},
                       {'migrationReceiptSha256': 'invented'}, {'tenant': self.records[self.paths[0]]['tenant']},
                       {'schema': self.records[self.paths[0]]['schema']}, {'directory': str(self.root)}):
            self.write(self.paths[1], {**original, **change})
            with self.subTest(change=change), self.assertRaises((AssertionError, ValueError)):
                self.load()
        self.write(self.paths[1], original)

    def test_refuses_default_port_and_manifest_path_switch(self):
        for change in ({'port': 5432}, {'host': 'localhost'}, {'user': 'postgres'},
                       {'root': str(self.root.parent)}, {'fixtureId': 'a' * 32}):
            self.write(self.manifest_path, {**self.manifest, **change})
            with self.subTest(change=change), self.assertRaises((AssertionError, ValueError)):
                self.load()

    def test_runtime_has_no_credentials_or_mutable_history(self):
        rights = subject.runtime_contract()
        self.assertNotIn('password_hash', rights['user']['select'])
        for table in ('employee_code_audit', 'organization_command_receipt', 'organization_business_actor', 'company_event_outbox'):
            self.assertNotIn('delete', rights[table])
            self.assertNotIn('update', rights[table])
        self.assertNotIn('select', rights['employee_code_audit'])
        self.assertEqual(set(rights['employee']['update']), {'id', 'probation_end_date', 'probation_classification', 'probation_revision', 'updated_at'})
        self.assertEqual(rights['organization_grant_installation']['update'], ['installed_at'])
        self.assertNotIn('organization_payroll_job', rights)
        self.assertNotIn('update', rights['probation_admission'])
        self.assertNotIn('delete', rights['probation_admission'])
        self.assertNotIn('workflow_action', rights)

    def test_setup_is_exact_new_tenant_only_and_runtime_grants_are_named(self):
        source, target = [self.records[path] for path in self.paths]
        ids = {name: str(uuid.uuid4()) for name in ('sourceUser', 'sourceRole', 'organization', 'principal', 'sourceLink', 'sourceMembership', 'targetMembership', 'organizationRole', 'binding', 'policyAdmin', 'policyRole', 'workflow', 'workflowStep')}
        sql = subject.seed_sql(source, target, ids, 'org_employee_native_0123456789abcdef')
        self.assertIn('BEGIN;', sql)
        self.assertIn('COMMIT;', sql)
        self.assertIn("'employee:manage','ALL'", sql)
        self.assertIn('NOINHERIT NOREPLICATION NOBYPASSRLS', sql)
        self.assertIn('GRANT UPDATE ("id") ON', sql)
        self.assertIn('company_event_outbox_source_position_seq', sql)
        self.assertNotIn('GRANT ALL', sql)
        self.assertNotIn('GRANT SELECT ON', sql)
        self.assertNotIn('DELETE FROM', sql)
        self.assertNotIn('TRUNCATE', sql)
        self.assertNotIn('INSERT INTO employee(', sql)
        self.assertNotIn('INSERT INTO employee_code_policy', sql)
        self.assertNotIn('INSERT INTO probation_policy_version', sql)
        self.assertIn("'employee','probation_manage','ALL'", sql)
        self.assertIn("'PERMISSION','employee:probation_hr',false", sql)
        self.assertIn(target['schema'], sql)

    def test_native_guard_is_one_new_exact_final_receipt(self):
        target = self.records[self.paths[1]]
        subject.validate_native_inputs(self.manifest_path, self.paths[1], self.manifest, target)
        for change in ({'tenantReceipts': 0}, {'domain': 'employee'}, {'schema': 'public'},
                       {'migrationReceiptSha256': 'wrong'}, {'database': 'postgres'}):
            with self.subTest(change=change), self.assertRaises((AssertionError, ValueError)):
                subject.validate_native_inputs(self.manifest_path, self.paths[1], self.manifest, {**target, **change})

    def test_native_seed_never_inserts_business_acceptance_evidence(self):
        target = self.records[self.paths[1]]
        ids = {name: str(uuid.uuid4()) for name in subject.NATIVE_IDS}
        sql = subject.native_seed_sql(target, ids, 'probation_admission_native_0123456789abcdef')
        self.assertIn('prejoining_candidate(id,tenant_id,email,status,revision,config,answers,created_by,created_at,updated_at)', sql)
        for table in ('employee', 'probation_policy_version', 'probation_admission',
                      'probation_admission_review', 'probation_case_revision', 'employee_code_audit'):
            self.assertNotIn('INSERT INTO ' + table + '(', sql)
        self.assertIn("'prejoining','review','ALL'", sql)
        self.assertIn("'payroll','manage','ALL'", sql)
        self.assertIn("'leave','manage','ALL'", sql)
        self.assertNotIn('GRANT ALL', sql)
        self.assertNotIn('DELETE FROM', sql)
        rights = subject.native_runtime_contract()
        self.assertNotIn('update', rights['probation_admission'])
        self.assertNotIn('delete', rights['probation_admission_review'])
        self.assertIn('probation_fact_revision', rights['employee']['select'])
        self.assertIn('date_of_joining', rights['employee']['update'])

    def test_native_control_projection_preserves_current_actor_row_locks(self):
        rights = subject.native_runtime_contract()
        self.assertIn('id', rights['role'].get('update', []))
        self.assertIn('name', rights['role']['select'])
        target = self.records[self.paths[1]]
        ids = {name: str(uuid.uuid4()) for name in subject.NATIVE_IDS}
        sql = subject.native_seed_sql(target, ids, 'probation_admission_native_0123456789abcdef')
        self.assertIn('GRANT UPDATE ("id") ON "' + target['schema'] + '"."role"', sql)
        self.assertNotIn('name', rights['role']['update'])

    def test_native_local_writes_retain_the_complete_production_invoker_closure(self):
        rights = subject.native_runtime_contract()
        from organization_employee_columns import ORGANIZATION_EMPLOYEE_COLUMNS
        for table, operations in ORGANIZATION_EMPLOYEE_COLUMNS['hrms_company_employee'].items():
            for operation, columns in operations.items():
                with self.subTest(table=table, operation=operation):
                    self.assertTrue(set(columns).issubset(rights.get(table, {}).get(operation, [])))
        for table in ('organization_membership_installation', 'organization_grant_installation'):
            self.assertNotIn('update', rights[table])
        for table in ('actor_ref', 'organization_command_receipt', 'organization_business_actor'):
            self.assertNotIn(table, rights)

    def test_native_generic_doj_and_type_updates_have_no_identity_write_permission(self):
        rights = subject.native_runtime_contract()
        self.assertTrue({'date_of_joining', 'employment_type', 'updated_at'} <= set(rights['employee']['update']))
        self.assertNotIn('user_id', rights['employee']['update'])
        self.assertNotIn('employee_code', rights['employee']['update'])
        self.assertNotIn('user_session', rights)

    def test_actor_lock_delta_is_exact_and_preserves_all_other_declared_rights(self):
        import refresh_probation_admission_actor_lock as refresh
        expected = subject.native_runtime_contract()
        old = refresh.expected_contract(False)
        self.assertEqual(refresh.DELTA, {'role': {'update': ['id']}})
        self.assertNotIn('update', old['role'])
        old['role']['update'] = ['id']
        self.assertEqual(old, expected)
        sql = refresh.delta_sql('controls_chain_1797629311708229100',
                                'probation_admission_native_77c2533ce1884472')
        self.assertEqual(sql.count('GRANT '), 1)
        self.assertIn('GRANT UPDATE ("id") ON', sql)
        self.assertNotIn('INSERT', sql)
        self.assertNotIn('DELETE', sql)
        self.assertNotIn('ALL', sql)

    def test_signed_review_binds_receipts_ids_sql_and_the_declared_profile(self):
        source_path, target_path = self.paths
        source, target = [self.records[path] for path in self.paths]
        ids = {name: str(uuid.uuid4()) for name in subject.SIGNED_IDS}
        review_path = self.root / 'source-only-review.json'
        def bytes_for(path):
            if path == review_path.with_suffix('.sql'):
                return sql.encode('utf-8')
            return str(self.records[path]).encode('utf-8')
        with patch.object(Path, 'read_bytes', bytes_for):
            review, sql = subject.signed_review(self.manifest_path, source_path, target_path, source, target, ids)
            with patch.object(subject, 'read', return_value=review):
                self.assertEqual(subject.validated_signed_review(review_path, self.manifest_path,
                                 source_path, target_path, source, target), (review, sql))
            for change in ({'runtimeRole': 'controls_fixture'}, {'sqlSha256': '0' * 64},
                           {'manifestSha256': '0' * 64}, {'runtimeContract': {}}):
                with self.subTest(change=change), patch.object(subject, 'read', return_value={**review, **change}), self.assertRaises(AssertionError):
                    subject.validated_signed_review(review_path, self.manifest_path, source_path,
                                                    target_path, source, target)

    def test_retired_synthetic_prejoining_command_stops_before_manifest_or_database(self):
        script = subject.WORKSPACE / 'hrms-svc/scripts/employee_controls_fixture.py'
        absent = subject.WORKSPACE / '.codex-tmp/RETIRED_PREJOINING_MUST_NOT_READ_MANIFEST.json'
        self.assertFalse(absent.exists())
        result = subprocess.run([sys.executable, str(script), '--manifest', str(absent),
                                 '--prepare-prejoining'], capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 2)
        self.assertIn('retired', result.stderr)
        self.assertIn('probation_admission_final_chain_owned', result.stderr)
        self.assertNotIn('Traceback', result.stderr)

    def test_seed_receipt_hash_uses_exact_written_utf8_bytes_without_newline_translation(self):
        seed = 'BEGIN;\n-- élan\nCOMMIT;\n'
        path = Mock(spec=Path)
        path.read_bytes.return_value = seed.encode('utf-8')
        digest = subject.write_seed_sql(path, seed)
        path.write_bytes.assert_called_once_with(seed.encode('utf-8'))
        path.read_bytes.assert_called_once_with()
        path.write_text.assert_not_called()
        self.assertEqual(digest, hashlib.sha256(seed.encode('utf-8')).hexdigest())


if __name__ == '__main__':
    unittest.main()
