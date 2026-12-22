"""Exact-column, receipt-bound local roles for joined probation and correction acceptance."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid
from owned_controls_fixture import ControlsFixture

source = Path(sys.argv[1]).resolve(strict=True)
record = json.loads(source.read_text(encoding='utf-8-sig'))
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
fixture = ControlsFixture(record['sourceManifest'], 'leave')
assert record['kind'] == 'owned-controls-fullchain-v1' and record['domain'] == 'leave'
assert source.parent.parent == Path(manifest['root']).resolve()
assert record['database'] == manifest['databases']['leave']
schema, tenant = record['schema'], record['tenant']
assert re.fullmatch(r'controls_chain_[a-z0-9_]+', schema)
assert str(uuid.UUID(tenant)) == tenant
if 'migrationReceiptSha256' in record:
    assert record['migrationReceiptSha256'] == fixture.migration_receipt_digest(schema)
    assert fixture.success(f"SELECT count(*) FROM {schema}.databasechangelog WHERE id IN ('0154-001-leave-policy-history-release','0156-001-probation-capability-catalogue') AND exectype IN ('EXECUTED','RERAN')") == '2'
    assert fixture.success(f"SELECT count(*)=4 AND bool_and(upper(btrim(m.code))='EMPLOYEE') FROM {schema}.permission p JOIN kabipay_ops.module m ON m.id=p.module_id WHERE p.resource='employee' AND p.action IN ('probation_manage','probation_hod','probation_hr','probation_waive')") == 't'
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
assert fixture.success(f"SELECT count(*) FROM information_schema.tables WHERE table_schema='{schema}' AND table_name='leave_history_balance_movement'") == '1'

sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
from probation_columns import PROBATION_COMPANY_COLUMNS, PROBATION_HISTORY_DRAFT_COMPANY_COLUMNS
from policy import REQUIRED_COMPANY_COLUMNS, BUSINESS_COMPANY_COLUMNS
from feedback_columns import FEEDBACK_COMPANY_COLUMNS
from organization_employee_columns import ORGANIZATION_EMPLOYEE_COLUMNS, ORGANIZATION_EMPLOYEE_SEQUENCES

def identifier(value):
    assert re.fullmatch(r'[a-z_][a-z0-9_]{0,62}', value)
    return '"' + value + '"'

# Baseline Leave sources used by the correction. The probation profiles supply
# their complete new source graph; no privileges are discovered from the DB.
leave_baseline = {'employee', 'leave_balance', 'leave_policy', 'leave_type',
                  'leave_accrual_enrollment', 'leave_accrual_period',
                  'leave_accrual_adjustment', 'leave_carry_transfer'}
suffix = uuid.uuid4().hex[:16]
roles = {service: f'probation_{service}_{suffix}' for service in ['employee', 'leave', 'maintenance']}
rights = {}
for service, role in roles.items():
    profile = 'hrms_company_' + service
    tables = rights[service] = {}
    contracts = [PROBATION_COMPANY_COLUMNS, PROBATION_HISTORY_DRAFT_COMPANY_COLUMNS]
    if service == 'employee':
        contracts += [{profile: {'employee_probation_audit': FEEDBACK_COMPANY_COLUMNS[profile]['employee_probation_audit']}}]
        contracts += [ORGANIZATION_EMPLOYEE_COLUMNS]
    if service == 'leave':
        contracts += [{profile: {table: operations for table, operations in contract.get(profile, {}).items() if table in leave_baseline}}
                      for contract in [REQUIRED_COMPANY_COLUMNS, BUSINESS_COMPANY_COLUMNS]]
    for contract in contracts:
        for table, operations in contract.get(profile, {}).items():
            for operation, columns in operations.items():
                assert operation in ('select', 'insert', 'update') and columns is not True
                tables.setdefault(table, {}).setdefault(operation, set()).update(columns)

statements = []
sequences = {'employee': ORGANIZATION_EMPLOYEE_SEQUENCES['hrms_company_employee'], 'leave': [], 'maintenance': []}
for service, role in roles.items():
    assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'
    statements += [f'CREATE ROLE {identifier(role)} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
                   f'GRANT CONNECT ON DATABASE {identifier(record["database"])} TO {identifier(role)}',
                   f'GRANT USAGE ON SCHEMA {identifier(schema)} TO {identifier(role)}']
    for table, operations in sorted(rights[service].items()):
        assert fixture.success(f"SELECT to_regclass('{schema}.{table}') IS NOT NULL") == 't', f'missing reviewed source table: {table}'
        for operation, columns in sorted(operations.items()):
            projection = ','.join(identifier(column) for column in sorted(columns))
            statements.append(f'GRANT {operation.upper()} ({projection}) ON {identifier(schema)}.{identifier(table)} TO {identifier(role)}')
    for sequence in sequences[service]:
        assert fixture.success(f"SELECT to_regclass('{schema}.{sequence}') IS NOT NULL") == 't'
        statements.append(f'GRANT USAGE ON SEQUENCE {identifier(schema)}.{identifier(sequence)} TO {identifier(role)}')
fixture.success('BEGIN;\n' + ';\n'.join(statements) + ';\nCOMMIT;')

# Verify the fixed projection after installation. This never discovers new grants.
for service, role in roles.items():
    checks = [f"has_column_privilege('{role}','{schema}.{table}','{column}','{operation.upper()}')"
              for table, operations in rights[service].items()
              for operation, columns in operations.items() for column in columns]
    checks += [f"has_sequence_privilege('{role}','{schema}.{sequence}','USAGE')" for sequence in sequences[service]]
    assert fixture.success('SELECT ' + ' AND '.join(checks)) == 't', service
    assert fixture.success(f"SELECT NOT EXISTS(SELECT 1 FROM pg_roles WHERE rolname='{role}' AND (rolsuper OR rolbypassrls OR rolcreatedb OR rolcreaterole OR rolreplication))") == 't'
    assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT')") == 't'
directory = Path(manifest['root']) / ('probation-runtime-' + suffix)
directory.mkdir(exist_ok=False)
serial_rights = {service: {table: {operation: sorted(columns) for operation, columns in operations.items()}
                         for table, operations in tables.items()} for service, tables in rights.items()}
projection = {'tables': serial_rights, 'sequenceUsage': sequences}
receipt = dict(kind='owned-probation-runtime-v1', sourceManifest=record['sourceManifest'],
               sourceReceipt=str(source), database=record['database'], schema=schema, tenant=tenant,
               migrationReceiptSha256=record.get('migrationReceiptSha256'),
               roles=roles, rights=serial_rights, sequenceUsage=sequences, verifiedProjection=True,
               rightsHash=hashlib.sha256(json.dumps(projection, sort_keys=True).encode()).hexdigest())
path = directory / 'receipt.json'
path.write_text(json.dumps(receipt, indent=2), encoding='utf-8')
print(json.dumps(dict(receipt=str(path), roles=roles, schema=schema, verifiedProjection=True, rightsHash=receipt['rightsHash']), indent=2))
