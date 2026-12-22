"""One reviewed row-lock column on an existing exact owned Expense login."""
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture


def refresh_workflow_lock(source, prior_source_sha=None):
    base = json.loads(source.read_text(encoding='utf-8'))
    assert source.name == 'financial-service.json'
    assert base['kind'] == 'owned-financial-command-fixture-v1' and base['domain'] == 'payroll'
    fixture = ControlsFixture(base['sourceManifest'], 'payroll')
    manifest = json.loads(Path(base['sourceManifest']).read_text(encoding='utf-8-sig'))
    directory = source.parent
    assert directory == Path(base['directory']).resolve(strict=True)
    assert directory.parent == Path(manifest['root']).resolve(strict=True)
    assert re.fullmatch(r'financial-fullchain-[a-f0-9]{32}', directory.name)
    assert base['database'] == manifest['databases']['payroll']
    schema, tenant = base['schema'], str(uuid.UUID(base['tenant']))
    assert uuid.UUID(tenant).int and re.fullmatch(r'financial_chain_[0-9]{10,25}', schema)
    assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
    assert fixture.migration_receipt_digest(schema) == base['migrationReceiptSha256']
    assert fixture.success(f'SELECT COUNT(*) FROM {schema}.databasechangelog') == str(base['tenantReceipts'])
    base_sql = (directory / 'financial-runtime-grants.sql').read_text(encoding='utf-8')
    assert hashlib.sha256(base_sql.encode()).hexdigest() == base['runtimeContractSha256']
    destination = directory / 'financial-expense-service.json'
    record = json.loads(destination.read_text(encoding='utf-8'))
    assert record['kind'] == 'owned-financial-expense-fixture-v1'
    assert Path(record['sourceServiceReceipt']).resolve(strict=True) == source
    current_source_sha = hashlib.sha256(source.read_bytes()).hexdigest()
    if prior_source_sha is None:
        assert record['sourceServiceReceiptSha256'] == current_source_sha
    else:
        assert re.fullmatch(r'[a-f0-9]{64}', prior_source_sha)
        assert record['sourceServiceReceiptSha256'] == prior_source_sha
        assert prior_source_sha != current_source_sha
        prior_path = Path(base['priorServiceReceipt']).resolve(strict=True)
        assert prior_path.parent == directory
        assert prior_path.name == 'financial-service-' + prior_source_sha + '.json'
        prior_bytes = prior_path.read_bytes()
        assert hashlib.sha256(prior_bytes).hexdigest() == prior_source_sha
        assert base['priorServiceReceiptSha256'] == prior_source_sha
        prior = json.loads(prior_bytes)
        stable = ('kind', 'sourceManifest', 'domain', 'database', 'schema', 'tenant',
                  'tenantReceipts', 'directory', 'user', 'manager', 'checker', 'employee',
                  'workflow', 'step', 'leaveType', 'role', 'runtimeRole',
                  'migrationReceiptSha256', 'upgradeReceipt')
        for key in stable:
            assert prior[key] == base[key], 'source identity or migration changed: ' + key
    for key in ('sourceManifest', 'domain', 'database', 'schema', 'tenant', 'directory', 'migrationReceiptSha256'):
        assert record[key] == base[key]
    role = 'expense_native_' + directory.name.removeprefix('financial-fullchain-')[:16]
    assert record['runtimeRole'] == role
    previous_path = directory / 'financial-expense-runtime.sql'
    previous = previous_path.read_text(encoding='utf-8')
    assert hashlib.sha256(previous.encode()).hexdigest() == record['runtimeContractSha256']
    assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit FROM pg_roles WHERE rolname='{role}'") == 't'
    assert fixture.success(f"SELECT COUNT(*) FROM pg_auth_members WHERE member=(SELECT oid FROM pg_roles WHERE rolname='{role}')") == '0'
    sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
    from expense_business_columns import EXPENSE_BUSINESS_COMPANY_COLUMNS
    assert EXPENSE_BUSINESS_COMPANY_COLUMNS['hrms_company_expense']['workflow']['update'] == ['id']
    if prior_source_sha is not None:
        # Rebind only the explicitly reviewed current organization grant-profile
        # revision of this same actual schema; this is not an upgrade bypass.
        from organization_payroll_columns import ORGANIZATION_PAYROLL_COLUMNS, ORGANIZATION_PAYROLL_SEQUENCES
        organization_sha = hashlib.sha256(json.dumps(
            {'columns': ORGANIZATION_PAYROLL_COLUMNS, 'sequences': ORGANIZATION_PAYROLL_SEQUENCES},
            sort_keys=True, separators=(',', ':')).encode()).hexdigest()
        assert base['organizationContractSha256'] == organization_sha
    delta_path = directory / 'financial-expense-workflow-lock.sql'
    assert not delta_path.exists(), 'immutable exact lock-column refresh is already retained'
    if prior_source_sha is not None:
        binding_path = directory / ('financial-expense-source-rebind-' + prior_source_sha[:16] + '-' + current_source_sha[:16] + '.json')
        assert not binding_path.exists(), 'source rebind evidence is immutable'
    sql = f'GRANT UPDATE ("id") ON "{schema}"."workflow" TO "{role}";\n'
    fixture.success('BEGIN;\n' + sql + 'COMMIT;')
    assert fixture.success(f"SELECT has_column_privilege('{role}','{schema}.workflow','id','UPDATE') AND NOT has_column_privilege('{role}','{schema}.workflow','name','UPDATE')") == 't'
    assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT') AND NOT has_any_column_privilege('{role}','{schema}.payroll_review_state','INSERT') AND NOT has_any_column_privilege('{role}','{schema}.payroll_period_input','UPDATE') AND NOT has_table_privilege('{role}','{schema}.employee_liability_event','DELETE')") == 't'
    combined = previous + '\n' + sql
    delta_path.write_text(sql, encoding='utf-8')
    previous_path.write_text(combined, encoding='utf-8')
    record['runtimeContractSha256'] = hashlib.sha256(combined.encode()).hexdigest()
    record['sourceServiceReceiptSha256'] = current_source_sha
    if prior_source_sha is not None:
        record['priorSourceServiceReceiptSha256'] = prior_source_sha
        record['organizationContractSha256'] = base['organizationContractSha256']
        binding = {'kind': 'owned-financial-expense-source-rebind-v1',
                   'sourceServiceReceipt': str(source), 'priorServiceReceipt': str(prior_path),
                   'priorSourceServiceReceiptSha256': prior_source_sha,
                   'sourceServiceReceiptSha256': current_source_sha,
                   'migrationReceiptSha256': base['migrationReceiptSha256'],
                   'organizationContractSha256': base['organizationContractSha256'],
                   'stableIdentityFields': list(stable), 'expenseRuntimeDelta': str(delta_path)}
        binding_path.write_text(json.dumps(binding, indent=2), encoding='utf-8')
    destination.write_text(json.dumps(record, indent=2), encoding='utf-8')
    print('Exact Expense workflow row-lock grant verified:', destination)
