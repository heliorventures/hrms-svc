"""Exact owned Expense private producer grants and synthetic delivery bootstrap.

No destination, URL, production key, broker state, cleanup or business approval is
installed. The native test must execute the real transactional producer.
"""
import base64
import hashlib
import json
from pathlib import Path
import re
import secrets
import sys
import uuid

from owned_controls_fixture import ControlsFixture


def prepare(source):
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
    assert record['sourceServiceReceiptSha256'] == hashlib.sha256(source.read_bytes()).hexdigest()
    for key in ('sourceManifest', 'domain', 'database', 'schema', 'tenant', 'directory', 'migrationReceiptSha256'):
        assert record[key] == base[key]
    role = 'expense_native_' + directory.name.removeprefix('financial-fullchain-')[:16]
    assert record['runtimeRole'] == role and 'privateDeliveryKeysFile' not in record
    previous_path = directory / 'financial-expense-runtime.sql'
    previous = previous_path.read_text(encoding='utf-8')
    assert hashlib.sha256(previous.encode()).hexdigest() == record['runtimeContractSha256']
    assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls AND NOT rolinherit FROM pg_roles WHERE rolname='{role}'") == 't'
    assert fixture.success(f"SELECT COUNT(*) FROM pg_auth_members WHERE member=(SELECT oid FROM pg_roles WHERE rolname='{role}')") == '0'
    assert fixture.success(f"SELECT COUNT(*) FROM {schema}.webhook_subscription WHERE tenant_id='{tenant}' AND is_active") == '0'
    assert fixture.success(f"SELECT COUNT(*) FROM {schema}.private_delivery_receipt WHERE tenant_id='{tenant}'") == '0'
    source_count = fixture.success(f'SELECT COUNT(*) FROM {schema}.private_source_cutover')
    assert source_count in ('0', '1')
    if source_count == '1':
        assert fixture.success(f"SELECT tenant_id='{tenant}'::uuid AND source_database=current_database() AND source_schema='{schema}' AND producer_generation=1 AND state='PREPARED' AND NOT writers_fenced FROM {schema}.private_source_cutover") == 't'
    sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
    from expense_private_delivery_columns import EXPENSE_PRIVATE_DELIVERY_COLUMNS, EXPENSE_PRIVATE_DELIVERY_SEQUENCES
    assert set(EXPENSE_PRIVATE_DELIVERY_COLUMNS) == {'hrms_company_expense'}
    assert EXPENSE_PRIVATE_DELIVERY_SEQUENCES == {'hrms_company_expense': ['company_event_outbox_source_position_seq']}
    rights = EXPENSE_PRIVATE_DELIVERY_COLUMNS['hrms_company_expense']
    sql = []
    for table, operations in rights.items():
        assert re.fullmatch(r'[a-z_]+', table)
        for operation, columns in operations.items():
            assert operation in ('select', 'insert', 'update') and all(re.fullmatch(r'[a-z_]+', c) for c in columns)
            sql.append(f'GRANT {operation.upper()} ({",".join(chr(34)+c+chr(34) for c in columns)}) ON "{schema}"."{table}" TO "{role}";')
    sql.append(f'GRANT USAGE ON SEQUENCE "{schema}"."company_event_outbox_source_position_seq" TO "{role}";')
    contract_sha = hashlib.sha256(json.dumps({'columns': EXPENSE_PRIVATE_DELIVERY_COLUMNS,
        'sequences': EXPENSE_PRIVATE_DELIVERY_SEQUENCES}, sort_keys=True, separators=(',', ':')).encode()).hexdigest()
    delta_path = directory / ('financial-expense-private-delivery-' + contract_sha[:16] + '.sql')
    assert not delta_path.exists()
    keys_path = directory / ('synthetic-expense-delivery-keys-' + uuid.uuid4().hex + '.json')
    keys = {'schema_version': 1, 'keys': [{'tenant_id': tenant, 'purpose': 'delivery',
        'key_id': 'owned-expense-delivery-v1', 'key_b64': base64.b64encode(secrets.token_bytes(32)).decode(), 'active': True}]}
    keys_bytes = json.dumps(keys, separators=(',', ':')).encode()
    with keys_path.open('xb') as output:
        output.write(keys_bytes)
    grant_sql = '\n'.join(sql) + '\n'
    seed = f'INSERT INTO "{schema}".private_source_cutover(tenant_id) VALUES(\'{tenant}\');' if source_count == '0' else ''
    fixture.success('BEGIN;\n' + grant_sql + seed + '\nCOMMIT;')
    checks = [f"has_column_privilege('{role}','{schema}.{table}','{column}','{operation.upper()}')"
              for table, operations in rights.items() for operation, columns in operations.items() for column in columns]
    assert fixture.success('SELECT ' + ' AND '.join(checks)) == 't'
    assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.webhook_subscription','endpoint_url','SELECT') AND NOT has_column_privilege('{role}','{schema}.webhook_subscription','secret_hash','SELECT') AND NOT has_column_privilege('{role}','{schema}.private_source_cutover','producer_generation','UPDATE') AND NOT has_column_privilege('{role}','{schema}.private_delivery_receipt','broker_owned_at','UPDATE') AND NOT has_table_privilege('{role}','{schema}.company_event_outbox','DELETE') AND NOT has_sequence_privilege('{role}','{schema}.company_event_outbox_source_position_seq','UPDATE')") == 't'
    assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT') AND NOT has_any_column_privilege('{role}','{schema}.payroll_review_state','INSERT')") == 't'
    combined = previous + '\n' + grant_sql
    delta_path.write_text(grant_sql, encoding='utf-8')
    previous_path.write_text(combined, encoding='utf-8')
    record.update(runtimeContractSha256=hashlib.sha256(combined.encode()).hexdigest(),
                  privateDeliveryKeysFile=str(keys_path), privateDeliveryKeysSha256=hashlib.sha256(keys_bytes).hexdigest(),
                  privateDeliveryContractSha256=contract_sha, privateDeliveryGeneration=1)
    destination.write_text(json.dumps(record, indent=2), encoding='utf-8')
    print('Owned synthetic Expense private producer boundary verified:', destination)
