"""One reviewed eight-column append grant on an existing owned Payroll profile."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture


def refresh(source):
    source_bytes = source.read_bytes()
    record = json.loads(source_bytes)
    assert source.name == 'financial-service.json'
    assert record['kind'] == 'owned-financial-command-fixture-v1' and record['domain'] == 'payroll'
    fixture = ControlsFixture(record['sourceManifest'], 'payroll')
    manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
    directory = source.parent
    assert directory == Path(record['directory']).resolve(strict=True)
    assert directory.parent == Path(manifest['root']).resolve(strict=True)
    assert re.fullmatch(r'financial-fullchain-[a-f0-9]{32}', directory.name)
    assert record['database'] == manifest['databases']['payroll']
    schema, tenant = record['schema'], str(uuid.UUID(record['tenant']))
    assert uuid.UUID(tenant).int and re.fullmatch(r'financial_chain_[0-9]{10,25}', schema)
    assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
    assert fixture.migration_receipt_digest(schema) == record['migrationReceiptSha256']
    assert fixture.success(f'SELECT COUNT(*) FROM {schema}.databasechangelog') == str(record['tenantReceipts'])
    role = 'financial_native_' + directory.name.removeprefix('financial-fullchain-')[:16]
    assert record['runtimeRole'] == role
    grants_path = directory / 'financial-runtime-grants.sql'
    previous = grants_path.read_text(encoding='utf-8')
    assert hashlib.sha256(previous.encode()).hexdigest() == record['runtimeContractSha256']
    assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit FROM pg_roles WHERE rolname='{role}'") == 't'
    assert fixture.success(f"SELECT COUNT(*) FROM pg_auth_members WHERE member=(SELECT oid FROM pg_roles WHERE rolname='{role}')") == '0'
    sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
    from business_columns import BUSINESS_COMPANY_COLUMNS
    columns = ['leave_request_id', 'tenant_id', 'employee_id', 'from_date', 'to_date', 'approved_days', 'date_units', 'created_at']
    rights = BUSINESS_COMPANY_COLUMNS['hrms_company_payroll']['payroll_unpaid_leave_allocation']
    assert rights == {'select': columns, 'insert': columns}
    assert fixture.success('SELECT ' + ' AND '.join(
        f"has_column_privilege('{role}','{schema}.payroll_unpaid_leave_allocation','{column}','SELECT')" for column in columns)) == 't'
    delta_path = directory / 'financial-runtime-lwp-allocation-freeze.sql'
    assert not delta_path.exists(), 'the exact append grant receipt is immutable'
    prior_sha = hashlib.sha256(source_bytes).hexdigest()
    prior_path = directory / ('financial-service-' + prior_sha + '.json')
    if prior_path.exists():
        assert prior_path.read_bytes() == source_bytes
    else:
        with prior_path.open('xb') as snapshot:
            snapshot.write(source_bytes)
    sql = f'GRANT INSERT ({",".join(chr(34)+c+chr(34) for c in columns)}) ON "{schema}".payroll_unpaid_leave_allocation TO "{role}";\n'
    fixture.success('BEGIN;\n' + sql + 'COMMIT;')
    assert fixture.success('SELECT ' + ' AND '.join(
        f"has_column_privilege('{role}','{schema}.payroll_unpaid_leave_allocation','{column}','INSERT')" for column in columns)) == 't'
    assert fixture.success(f"SELECT NOT has_any_column_privilege('{role}','{schema}.payroll_unpaid_leave_allocation','UPDATE') AND NOT has_table_privilege('{role}','{schema}.payroll_unpaid_leave_allocation','DELETE') AND NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT')") == 't'
    combined = previous + '\n' + sql
    delta_path.write_text(sql, encoding='utf-8')
    grants_path.write_text(combined, encoding='utf-8')
    record.update(runtimeContractSha256=hashlib.sha256(combined.encode()).hexdigest(),
                  priorServiceReceipt=str(prior_path), priorServiceReceiptSha256=prior_sha)
    source.write_text(json.dumps(record, indent=2), encoding='utf-8')
    print('Exact owned approved-LWP allocation append grant verified:', source)


if __name__ == '__main__':
    refresh(Path(sys.argv[1]).resolve(strict=True))
