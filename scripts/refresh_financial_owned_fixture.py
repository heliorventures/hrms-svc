"""Receipt-bound native grants: separate reviewed actor/context and SELECT deltas."""
import hashlib
import json
from pathlib import Path
import re
import sys

from owned_controls_fixture import ControlsFixture


def refresh(source, upgrade_path, baseline=False, loan_exit_guard=False, outbox_sequence=False, organization=False):
    assert sum((baseline, loan_exit_guard, outbox_sequence, organization)) <= 1, 'reviewed deltas have separate immutable receipts'
    source_bytes = source.read_bytes()
    source_sha = hashlib.sha256(source_bytes).hexdigest()
    record = json.loads(source_bytes)
    upgrade = json.loads(upgrade_path.read_text(encoding='utf-8'))
    assert record['kind'] == 'owned-financial-command-fixture-v1'
    assert upgrade['kind'] == 'owned-controls-fullchain-v1' and upgrade['domain'] == 'payroll'
    fixture = ControlsFixture(record['sourceManifest'], 'payroll')
    manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
    directory = Path(record['directory']).resolve(strict=True)
    assert source.name == 'financial-service.json' and source.parent == directory
    assert directory.parent == Path(manifest['root']).resolve() and upgrade_path.parent == directory
    for key in ('sourceManifest', 'domain', 'database', 'schema', 'tenant', 'directory'):
        assert record[key] == upgrade[key]
    assert record['database'] == manifest['databases']['payroll']
    schema, tenant, role = record['schema'], record['tenant'], record['runtimeRole']
    assert re.fullmatch(r'financial_chain_[0-9]{10,25}', schema)
    assert role == 'financial_native_' + directory.name.removeprefix('financial-fullchain-')[:16]
    assert re.fullmatch(r'financial_native_[a-f0-9]{16}', role)
    assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
    assert '0155' in upgrade['includedMigrations']
    assert fixture.migration_receipt_digest(schema) == upgrade['migrationReceiptSha256']
    assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(upgrade['tenantReceipts'])
    original = directory / 'receipt.json'
    assert hashlib.sha256(original.read_bytes()).hexdigest() == upgrade['sourceReceiptSha256']
    grants_path = directory / 'financial-runtime-grants.sql'
    previous = grants_path.read_text(encoding='utf-8')
    assert hashlib.sha256(previous.encode()).hexdigest() == record['runtimeContractSha256']
    assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit FROM pg_roles WHERE rolname='{role}'") == 't'
    sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
    from payables_columns import PAYROLL
    from business_columns import BUSINESS_COMPANY_COLUMNS
    from policy import REQUIRED_COMPANY_SEQUENCES
    from organization_payroll_columns import ORGANIZATION_PAYROLL_COLUMNS, ORGANIZATION_PAYROLL_SEQUENCES
    delta = {
        'employee_liability': {'select': 'created_by_principal_id authority_context', 'insert': 'created_by_principal_id authority_context'},
        'employee_liability_allocation': {'select': 'created_by_principal_id updated_by_principal_id authority_context', 'insert': 'created_by_principal_id authority_context', 'update': 'updated_by_principal_id authority_context'},
        'employee_liability_payment': {'select': 'actor_principal_id authority_context', 'insert': 'actor_principal_id authority_context'},
        'employee_liability_settlement': {'select': 'actor_principal_id authority_context', 'insert': 'actor_principal_id authority_context'},
        'employee_liability_command': {'select': 'actor_principal_id authority_context', 'insert': 'actor_principal_id authority_context'},
        'employee_liability_event': {'select': 'actor_principal_id authority_context', 'insert': 'actor_principal_id authority_context'},
        'employee_salary_prepayment_application': {'select': 'actor_principal_id authority_context', 'insert': 'actor_principal_id authority_context'},
    }
    if baseline:
        # Exact SELECT projections observed before execution in
        # reviewed_arrears/arrear_service, unpaid_leave_policy and Loans read.
        delta = {
            'payroll_arrear': {'select': 'id tenant_id employee_id amount reason status applied_payroll_cycle_id created_at updated_at'},
            'payroll_unpaid_leave_allocation': {'select': 'leave_request_id tenant_id employee_id from_date to_date approved_days date_units created_at'},
            'loan_unapplied_credit': {'select': 'tenant_id loan_id remaining_amount'},
        }
    if loan_exit_guard:
        # 0106 guard_exit_loan_inputs is an invoker trigger on Loan writes.
        # Its active-authorization EXISTS reads precisely these three columns.
        delta = {'loan_exit_approval_guard': {'select': 'tenant_id employee_id state'}}
        assert BUSINESS_COMPANY_COLUMNS['hrms_company_payroll']['loan_exit_approval_guard'] == {
            'select': ['tenant_id', 'employee_id', 'state']}
    if outbox_sequence:
        assert REQUIRED_COMPANY_SEQUENCES['hrms_company_payroll'] == ['company_event_outbox_source_position_seq']
        delta = {}
    if organization:
        # Frozen, reviewed production requirements, never inferred from a live
        # permission error or a generated model projection.
        assert set(ORGANIZATION_PAYROLL_COLUMNS) == {'hrms_company_payroll'}
        assert ORGANIZATION_PAYROLL_SEQUENCES == {'hrms_company_payroll': ['company_event_outbox_source_position_seq']}
        delta = {table: {operation: ' '.join(columns) for operation, columns in operations.items()}
                 for table, operations in ORGANIZATION_PAYROLL_COLUMNS['hrms_company_payroll'].items()}
        assert all(set(operations).issubset({'select', 'insert', 'update'}) for operations in delta.values())
        contract_sha = hashlib.sha256(json.dumps(
            {'columns': ORGANIZATION_PAYROLL_COLUMNS, 'sequences': ORGANIZATION_PAYROLL_SEQUENCES},
            sort_keys=True, separators=(',', ':')).encode()).hexdigest()
    statements = [f'-- actual migration receipt sha256: {upgrade["migrationReceiptSha256"]}']
    if organization:
        statements.append(f'-- reviewed organization contract sha256: {contract_sha}')
    if outbox_sequence or organization:
        statements.append(f'GRANT USAGE ON SEQUENCE "{schema}"."company_event_outbox_source_position_seq" TO "{role}";')
    for table, operations in delta.items():
        for operation, text in operations.items():
            columns = text.split()
            if not baseline and not loan_exit_guard and not organization:
                assert set(columns).issubset(PAYROLL[table][operation])
            statements.append(f'GRANT {operation.upper()} ({",".join(chr(34)+column+chr(34) for column in columns)}) ON "{schema}"."{table}" TO "{role}";')
    sql = '\n'.join(statements) + '\n'
    delta_kind = 'organization-contract' if organization else ('outbox-sequence' if outbox_sequence else ('loan-exit-guard' if loan_exit_guard else ('baseline-select' if baseline else '0155-actors')))
    suffix = '-' + contract_sha[:16] if organization else ''
    delta_path = directory / ('financial-runtime-' + delta_kind + '-' + upgrade['migrationReceiptSha256'][:16] + suffix + '.sql')
    assert not delta_path.exists(), 'this exact migration grant refresh is already retained'
    prior_path = directory / ('financial-service-' + source_sha + '.json')
    if prior_path.exists():
        assert prior_path.read_bytes() == source_bytes
    else:
        with prior_path.open('xb') as snapshot:
            snapshot.write(source_bytes)
    fixture.success('BEGIN;\n' + sql + '\nCOMMIT;')
    if outbox_sequence or organization:
        assert fixture.success(f"SELECT has_sequence_privilege('{role}','{schema}.company_event_outbox_source_position_seq','USAGE') AND NOT has_sequence_privilege('{role}','{schema}.company_event_outbox_source_position_seq','UPDATE')") == 't'
    for table, operations in delta.items():
        for operation, text in operations.items():
            for column in text.split():
                assert fixture.success(f"SELECT has_column_privilege('{role}','{schema}.{table}','{column}','{operation.upper()}')") == 't'
    assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT') AND NOT has_table_privilege('{role}','{schema}.loan_audit_event','DELETE')") == 't'
    combined = previous + '\n' + sql
    delta_path.write_text(sql, encoding='utf-8')
    grants_path.write_text(combined, encoding='utf-8')
    record.update(tenantReceipts=upgrade['tenantReceipts'], migrationReceiptSha256=upgrade['migrationReceiptSha256'],
                  upgradeReceipt=str(upgrade_path), runtimeContractSha256=hashlib.sha256(combined.encode()).hexdigest(),
                  priorServiceReceipt=str(prior_path), priorServiceReceiptSha256=source_sha)
    if organization:
        record['organizationContractSha256'] = contract_sha
    source.write_text(json.dumps(record, indent=2), encoding='utf-8')
    print('Exact ' + delta_kind + ' grant refresh verified:', source)
