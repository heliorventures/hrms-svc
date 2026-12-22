"""Refresh the frozen organization invoker contract on one exact owned workflow."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture


def read(path):
    return json.loads(path.read_text(encoding='utf-8-sig'))


receipt_path = Path(sys.argv[1]).resolve(strict=True)
record = read(receipt_path)
assert record['kind'] == 'owned-organization-payroll-workflow-v1'
manifest_path = Path(record['sourceManifest']).resolve(strict=True)
manifest = read(manifest_path)
root = Path(manifest['root']).resolve(strict=True)
assert receipt_path.parent.parent == root
parts = []
for field, domain, prefix, role_prefix, kind in (
    ('sourceReceipt', 'migration', 'controls_chain_', 'org_payable_native_', 'owned-organization-payable-fixture-v1'),
    ('targetReceipt', 'payroll', 'financial_chain_', 'financial_native_', 'owned-financial-command-fixture-v1'),
):
    path = Path(record[field]).resolve(strict=True)
    part = read(path)
    assert path.parent.parent == root and Path(part['sourceManifest']).resolve(strict=True) == manifest_path
    assert part['kind'] == kind and part['domain'] == domain
    assert part['database'] == manifest['databases'][domain]
    assert re.fullmatch(prefix + r'[0-9]{10,25}', part['schema'])
    assert str(uuid.UUID(part['tenant'])) == part['tenant'] and uuid.UUID(part['tenant']).int
    suffix = path.parent.name.removeprefix('financial-fullchain-').removeprefix('fullchain-')
    assert re.fullmatch(r'[a-f0-9]{32}', suffix) and part['runtimeRole'] == role_prefix + suffix[:16]
    fixture = ControlsFixture(manifest_path, domain)
    assert fixture.success(f"SELECT tenant_id::text FROM {part['schema']}.tenant_email_settings") == part['tenant']
    digest_field = 'targetMigrationSha256' if domain == 'payroll' else 'sourceMigrationSha256'
    assert fixture.migration_receipt_digest(part['schema']) == record[digest_field]
    assert fixture.success(f"SELECT count(*) FROM {part['schema']}.databasechangelog WHERE id='0155-001-organization-payable-actors'") == '1'
    parts.append((path, part, fixture))
source, target = parts[0][1], parts[1][1]
assert source['tenant'] != target['tenant'] and source['database'] != target['database']
assert source['principal'] == target['checker'] and record['checkerPrincipal'] != source['principal']
target_path, target, fixture = parts[1]
assert target_path.parent == receipt_path.parent
schema, tenant, role = target['schema'], target['tenant'], target['runtimeRole']
assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit AND NOT EXISTS(SELECT 1 FROM pg_auth_members m WHERE r.oid IN(m.roleid,m.member)) FROM pg_roles r WHERE rolname='{role}'") == 't'
sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
from organization_payroll_columns import ORGANIZATION_PAYROLL_COLUMNS, ORGANIZATION_PAYROLL_SEQUENCES
assert set(ORGANIZATION_PAYROLL_COLUMNS) == {'hrms_company_payroll'}
contract = {'columns': ORGANIZATION_PAYROLL_COLUMNS, 'sequences': ORGANIZATION_PAYROLL_SEQUENCES}
digest = hashlib.sha256(json.dumps(contract, sort_keys=True, separators=(',', ':')).encode()).hexdigest()
sql_path = receipt_path.parent / f'organization-runtime-{digest[:16]}.sql'
assert not sql_path.exists(), 'exact immutable refresh is already retained'
statements = []
for table, operations in ORGANIZATION_PAYROLL_COLUMNS['hrms_company_payroll'].items():
    assert re.fullmatch(r'[a-z_]+', table)
    for operation, columns in operations.items():
        assert operation in ('select', 'insert', 'update') and columns
        assert all(re.fullmatch(r'[a-z_]+', column) for column in columns)
        projection = ','.join('"' + column + '"' for column in columns)
        statements.append(f'GRANT {operation.upper()} ({projection}) ON "{schema}"."{table}" TO "{role}";')
assert ORGANIZATION_PAYROLL_SEQUENCES == {'hrms_company_payroll': ['company_event_outbox_source_position_seq']}
statements.append(f'GRANT USAGE ON SEQUENCE "{schema}".company_event_outbox_source_position_seq TO "{role}";')
sql = '-- reviewed organization contract sha256: ' + digest + '\n' + '\n'.join(statements) + '\n'
fixture.success('BEGIN;\n' + sql + '\nCOMMIT;')
assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT') AND NOT has_table_privilege('{role}','{schema}.employee_liability_event','DELETE') AND NOT has_column_privilege('{role}','{schema}.organization_command_receipt','principal_id','UPDATE') AND NOT has_sequence_privilege('{role}','{schema}.company_event_outbox_source_position_seq','UPDATE')") == 't'
sql_path.write_text(sql, encoding='utf-8')
record['organizationRuntimeContractSha256'] = digest
receipt_path.write_text(json.dumps(record, indent=2), encoding='utf-8')
print('Exact owned organization runtime refresh verified:', sql_path)
