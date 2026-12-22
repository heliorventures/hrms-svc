"""Copy only the accepted synthetic three-year release baseline into a fresh chain.

Both receipts must belong to this run's owned Leave database. The destination
must have real 0146/0153/0154 Liquibase receipts with its recorded digest. No DDL,
receipt fabrication, disabled guards, or application commands use owner access.
"""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture


def load(path):
    path = Path(path).resolve(strict=True)
    value = json.loads(path.read_text(encoding='utf-8-sig'))
    assert value['kind'] == 'owned-controls-fullchain-v1' and value['domain'] == 'leave'
    assert re.fullmatch(r'controls_chain_[a-z0-9_]+', value['schema'])
    assert str(uuid.UUID(value['tenant'])) == value['tenant']
    return path, value


target_path, target = load(sys.argv[1])
source_path, source = load(sys.argv[2])
fixture = ControlsFixture(target['sourceManifest'], 'leave')
manifest = json.loads(Path(target['sourceManifest']).read_text(encoding='utf-8-sig'))
root = Path(manifest['root']).resolve()
assert target_path.parent.parent == source_path.parent.parent == root
assert source['sourceManifest'] == target['sourceManifest']
assert source['database'] == target['database'] == manifest['databases']['leave']
assert source['schema'] == 'controls_chain_1797468273946077900'
assert source['tenant'] == 'ef60c19c-5dfe-4c21-8470-f6338aa0315b'
assert source_path.parent.name == 'fullchain-2905249e4acd40e5b90cc497f3494aa1'
assert target['schema'] != source['schema'] and target['tenant'] != source['tenant']
assert target['migrationReceiptSha256'] == fixture.migration_receipt_digest(target['schema'])
s, d, old_tenant, tenant = source['schema'], target['schema'], source['tenant'], target['tenant']
employee = 'c0050000-0000-4000-8000-000000000101'
actor = 'c0050000-0000-4000-8000-000000000007'
role = 'c0050000-0000-4000-8000-000000000111'
leave_type = 'c0050000-0000-4000-8000-000000000002'
policy = 'c0050000-0000-4000-8000-000000000003'
probation_policy = 'c0050000-0000-4000-8000-000000000004'
assert fixture.success(f"SELECT tenant_id::text FROM {d}.tenant_email_settings") == tenant
assert fixture.success(f"SELECT count(*) FROM {d}.databasechangelog WHERE (id='0146-001-probation-confirmation-workflow' OR id='0154-001-leave-policy-history-release' OR id='0153-001-leave-encashment-balance') AND exectype IN ('EXECUTED','RERAN')") == '3'
assert fixture.success(f"SELECT count(*) FROM {d}.employee WHERE id='{employee}'") == '0'
assert fixture.success(f"SELECT status='ACTIVE' AND confirmation_provenance='HR_CONFIRMED' AND date_of_joining='2024-11-15' AND confirmation_date='2026-02-15' FROM {s}.employee WHERE tenant_id='{old_tenant}' AND id='{employee}'") == 't'
assert fixture.success(f"SELECT count(*)=3 AND sum(CASE WHEN year=2026 THEN balance_days ELSE 0 END)=4 FROM {s}.leave_balance WHERE tenant_id='{old_tenant}' AND employee_id='{employee}'") == 't'
assert fixture.success(f"SELECT count(*)=3 AND bool_and(revision=1 AND correction_id IS NULL) FROM {s}.probation_release_reconciliation WHERE tenant_id='{old_tenant}' AND employee_id='{employee}'") == 't'


def copy(table, where, overrides=None):
    values = {'tenant_id': tenant, **(overrides or {})}
    # Only fixed synthetic records, identifiers and UUID values enter this SQL.
    payload = json.dumps(values).replace("'", "''")
    return (f'INSERT INTO {d}."{table}" SELECT (jsonb_populate_record(NULL::{d}."{table}",'
            f"to_jsonb(row)||'{payload}'::jsonb)).* FROM {s}.\"{table}\" row "
            f"WHERE row.tenant_id='{old_tenant}' AND ({where});")


statements = [
    'BEGIN;', f'SET search_path={d},public;',
    f"INSERT INTO \"user\"(id,tenant_id,username,password_hash) VALUES('{actor}','{tenant}','synthetic-history-reviewer','not-a-login');",
    copy('role', f"id='{role}'"),
    f"INSERT INTO user_role(user_id,role_id) VALUES('{actor}','{role}');",
    f"INSERT INTO role_permission(role_id,permission_id) SELECT '{role}',id FROM permission WHERE resource='leave' AND action='manage';",
    copy('permission_scope', f"role_id='{role}' AND resource='leave' AND action='manage'"),
    copy('leave_type', f"id='{leave_type}'"),
    copy('leave_policy', f"id='{policy}'"),
    copy('probation_policy_version', f"id='{probation_policy}'"),
    copy('employee', f"id='{employee}'", {'confirmation_date': None, 'confirmation_provenance': 'UNKNOWN', 'probation_classification': 'NONE', 'probation_revision': 0}),
    copy('probation_case_revision', f"employee_id='{employee}'"),
    copy('probation_outcome_event', f"employee_id='{employee}'"),
    f"UPDATE employee SET confirmation_date='2026-02-15',confirmation_provenance='HR_CONFIRMED',probation_classification='REQUIRED',probation_revision=1 WHERE id='{employee}' AND tenant_id='{tenant}';",
    copy('leave_policy_effective_version', f"leave_type_id='{leave_type}'"),
]
for table in ('leave_balance', 'leave_accrual_enrollment', 'leave_accrual_period',
              'leave_accrual_period_policy_evidence', 'leave_carry_transfer',
              'leave_carry_transfer_event', 'leave_accrual_year_close_evidence',
              'probation_release_reconciliation'):
    statements.append(copy(table, f"employee_id='{employee}'"))
statements += [f"DO $$ BEGIN IF NOT EXISTS(SELECT 1 FROM permission p JOIN role_permission rp ON rp.permission_id=p.id WHERE rp.role_id='{role}' AND p.resource='leave' AND p.action='manage') THEN RAISE EXCEPTION 'reviewer catalogue grant is required'; END IF; END $$;", 'COMMIT;']
fixture.success('\n'.join(statements))
assert fixture.success(f"SELECT count(*)=16 AND sum(days)=22.5 FROM {d}.leave_accrual_period WHERE tenant_id='{tenant}' AND employee_id='{employee}'") == 't'
record = dict(kind='owned-probation-history-baseline-v1', sourceReceipt=str(source_path),
              targetReceipt=str(target_path), migrationReceiptSha256=target['migrationReceiptSha256'],
              sourceSchema=s, schema=d, tenant=tenant, employee=employee,
              seedSha256=hashlib.sha256('\n'.join(statements).encode()).hexdigest())
result = target_path.parent / 'probation-history-baseline.json'
result.write_text(json.dumps(record, indent=2), encoding='utf-8')
print(json.dumps(record, indent=2))
