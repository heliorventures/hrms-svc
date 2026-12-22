"""The disposable loan bootstrap must satisfy the current authority contract."""
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
GENERATOR = ROOT / 'scripts/loan_runtime_fixture.py'


def generated(*arguments):
    result = subprocess.run([sys.executable, '-B', str(GENERATOR), *arguments],
                            text=True, capture_output=True, check=True)
    return result.stdout


def finance_generated(*arguments):
    result = subprocess.run([sys.executable, '-B', str(ROOT / 'scripts/payroll_loan_fixture.py'), *arguments],
                            text=True, capture_output=True, check=True)
    return result.stdout


class LoanAuthorityFixtureTests(unittest.TestCase):
    def test_default_bootstrap_supplies_real_relationship_and_actor_constraints(self):
        sql = generated()
        for contract in (
            'CREATE TABLE "loan_test".management_assignment',
            'CREATE TABLE "loan_test".actor_ref',
            'EXCLUDE USING gist',
            'fk_management_subject_actor',
            'fk_management_manager_actor',
            'management_local_manager_fk',
            'management_manager_company',
            'loan_posting_principal_fk',
            'loan_posting_actor_present',
            'loan_audit_principal_fk',
            'loan_audit_actor_present',
        ):
            self.assertTrue(contract in sql, contract)

    def test_additive_management_mode_is_available_without_recreating_upstream_tables(self):
        sql = generated('--part', 'management')
        self.assertIn('CREATE TABLE "loan_test".management_assignment', sql)
        self.assertNotIn('CREATE SCHEMA kabipay_ops', sql)
        self.assertNotIn('CREATE TABLE loan_test.workflow', sql)
        self.assertNotIn('ALTER TABLE loan_test.employee ADD COLUMN', sql)

    def test_metadata_mode_keeps_company_authority_in_company_database(self):
        sql = generated('--part', 'metadata')
        self.assertIn('CREATE SCHEMA kabipay_ops', sql)
        self.assertNotIn('management_assignment', sql)

    def test_finance_bootstrap_supplies_complete_current_reviewer_authority(self):
        sql = finance_generated()
        for table in ('role', 'permission', 'role_permission', 'user_role', 'permission_scope'):
            self.assertTrue(f'CREATE TABLE "loan_test".{table}' in sql, table)
        for constraint in ('pk_role_permission', 'pk_user_role', 'fk_user_role_user',
                           'fk_user_role_role', 'fk_role_permission_permission',
                           'fk_permission_scope_role', 'uq_permission_scope_role_resource_action'):
            self.assertTrue(constraint in sql, constraint)
        self.assertIn('CREATE OR REPLACE FUNCTION kabipay_ops.set_updated_at()', sql)

    def test_authority_repair_mode_does_not_recreate_financial_tables(self):
        sql = finance_generated('--part', 'authority')
        self.assertIn('CREATE TABLE "loan_test".user_role', sql)
        self.assertNotIn('CREATE TABLE loan_test.payslip', sql)
        self.assertNotIn('ADD COLUMN imported_exit_date', sql)

    def test_default_finance_bootstrap_includes_real_bounded_payroll_helpers(self):
        sql = finance_generated()
        for contract in ('hrms_lock_payroll_inputs_v1', 'hrms_payroll_input_fingerprint_v1',
                         'hrms_lock_payroll_period_input_v1', 'SECURITY INVOKER',
                         'SHARE ROW EXCLUSIVE MODE', 'ROW EXCLUSIVE MODE',
                         'PAYROLL_SNAPSHOT_CAPACITY_EXCEEDED', '33554432',
                         "pg_catalog.sha256", "session_user <> 'loan_fixture'",
                         "current_database() <> 'loan_phase_a'", 'kabipay_ops.tenant'):
            self.assertTrue(contract in sql, contract)

    def test_payroll_authority_repair_mode_installs_only_guarded_functions(self):
        sql = finance_generated('--part', 'payroll-authority')
        self.assertIn('hrms_lock_payroll_inputs_v1', sql)
        self.assertNotIn('CREATE TABLE', sql)
        self.assertNotIn('CREATE SCHEMA', sql)

    def test_company_profile_defers_to_real_production_helper_installation(self):
        sql = finance_generated('--database-profile', 'company')
        self.assertNotIn('hrms_lock_payroll_inputs_v1', sql)
        self.assertIn('CREATE TABLE "loan_test".user_role', sql)
        self.assertIn('CREATE OR REPLACE FUNCTION "loan_test".set_updated_at()', sql)
        self.assertNotIn('kabipay_ops.set_updated_at', sql)
        self.assertNotIn('CREATE TABLE "loan_test".private_source_cutover', sql)

    def test_default_finance_bootstrap_supplies_complete_forward_private_source(self):
        sql = finance_generated()
        for contract in ('private_source_cutover', 'private_delivery_receipt',
                         'private_domain_receipt', 'private_capture_source_marker',
                         'private_capture_evidence', 'private_pending_destination_owner',
                         'private_outbox_guard', 'private_receipt_guard',
                         'private_legacy_write_fence', 'private_assert_retirement',
                         'trg_audit_log_append_only', 'guard_private_finance_event',
                         'fk_separation_offboarding_event', "DEFAULT 'DRAFT'",
                         'Private outbox requires an encrypted scoped envelope',
                         'Private receipt identity is immutable'):
            self.assertTrue(contract in sql, contract)
        self.assertNotIn('DROP TABLE "loan_test".audit_log', sql)

    def test_private_source_repair_emits_real_migration_without_financial_recreation(self):
        sql = finance_generated('--part', 'private-source')
        self.assertNotIn('CREATE TABLE loan_test.payslip', sql)
        self.assertNotIn('hrms_payroll_input_fingerprint_v1', sql)
        sys.path.insert(0, str(ROOT / 'scripts'))
        import loan_private_source_fixture as fixture
        self.assertIn(fixture.forward_source().replace('${schema}', 'loan_test'), sql)
        self.assertIn('private_finance_writer_fence', sql)
        self.assertIn('private_finance_no_truncate', sql)

    def test_predeclared_columns_cannot_hide_new_forward_constraint_elements(self):
        sys.path.insert(0, str(ROOT / 'scripts'))
        import loan_private_source_fixture as fixture
        source = fixture.ET.parse(fixture.MIGRATIONS / '0066_lifecycle_validation_integrity/lifecycle_validation_integrity.xml')
        change = source.getroot().find(fixture.NS + 'changeSet')
        change.append(fixture.ET.Element(fixture.NS + 'addCheckConstraint'))
        with patch.object(fixture.ET, 'parse', return_value=source):
            with self.assertRaisesRegex(ValueError, 'forward elements changed'):
                fixture.validate_predeclared_offboarding_columns()

    def test_fixture_helper_bodies_preserve_entire_provisioning_algorithms(self):
        sys.path.insert(0, str(ROOT / 'scripts'))
        import loan_payroll_authority_fixture as fixture
        actual = fixture.adapted_bodies()
        restored = tuple(body.replace(fixture.FIXTURE_BINDING, fixture.SOURCE_BINDING)
                         .replace('"loan_test".', '"tenant_loan_fixture".') for body in actual)
        self.assertEqual(restored, fixture.source_bodies())

    def test_changed_provisioning_body_is_refused_until_reviewed(self):
        sys.path.insert(0, str(ROOT / 'scripts'))
        import loan_payroll_authority_fixture as fixture
        source = fixture.source_bodies()
        with patch.object(fixture, 'source_bodies', return_value=(*source[:2], source[2] + ' ')):
            with self.assertRaisesRegex(ValueError, 'body contract changed'):
                fixture.adapted_bodies()


if __name__ == '__main__':
    unittest.main()
