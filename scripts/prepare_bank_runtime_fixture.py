"""Grant only reviewed bank/payable projections to a new owned native-test login.

This is not a production grant runner. No connection URL or role override is
accepted; the exact guarded fixture manifest and unused bank schema are required.
"""
import hashlib
import json
from pathlib import Path
import re
import sys

from owned_controls_fixture import ControlsFixture

source = Path(sys.argv[1]).resolve(strict=True)
record = json.loads(source.read_text(encoding='utf-8'))
assert record['kind'] == 'owned-bank-command-fixture-v1' and 'runtimeRole' not in record
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
fixture = ControlsFixture(record['sourceManifest'], 'leave')
assert source.parent.parent == Path(manifest['root']).resolve()
assert record['database'] == manifest['databases']['leave']
receipt_path = Path(record['sourceReceipt']).resolve(strict=True)
assert receipt_path == source.parent / 'receipt.json'
assert hashlib.sha256(receipt_path.read_bytes()).hexdigest() == record['sourceReceiptSha256']
receipt = json.loads(receipt_path.read_text(encoding='utf-8'))
assert receipt['kind'] == 'owned-controls-fullchain-v1' and receipt['domain'] == 'leave'
for field in ('database', 'schema', 'tenant', 'sourceManifest', 'migrationReceiptSha256'):
    assert receipt[field] == record[field]
schema = record['schema']
assert re.fullmatch(r'controls_chain_[0-9]{10,25}', schema)
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == record['tenant']
assert receipt['tenantReceipts'] == 312
assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == '312'
assert fixture.migration_receipt_digest(schema) == record['migrationReceiptSha256']
assert fixture.success(f'SELECT count(*) FROM {schema}.bank_payment_batch') == '0'
role = 'bank_native_' + source.parent.name.removeprefix('fullchain-')[:16]
assert re.fullmatch(r'bank_native_[a-f0-9]{16}', role)
assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'

contracts_path = fixture.workspace / 'hrms-database/provisioning/runtime-grants'
sys.path.insert(0, str(contracts_path))
from bank_columns import BANK_COMPANY_COLUMNS
from payables_columns import PAYROLL, PAYABLE_FNF_SOURCE_COLUMNS

rights = {}
for contract in [PAYROLL, PAYABLE_FNF_SOURCE_COLUMNS, BANK_COMPANY_COLUMNS['hrms_company_payroll']]:
    for table, operations in contract.items():
        for operation, columns in operations.items():
            rights.setdefault(table, {}).setdefault(operation, set()).update(columns)

def identifier(value):
    assert re.fullmatch(r'[a-z_][a-z0-9_]{0,62}', value)
    return '"' + value + '"'

statements = [f'CREATE ROLE {identifier(role)} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
              f'GRANT CONNECT ON DATABASE {identifier(record["database"])} TO {identifier(role)}',
              f'GRANT USAGE ON SCHEMA {identifier(schema)} TO {identifier(role)}']
for table, operations in sorted(rights.items()):
    assert fixture.success(f"SELECT to_regclass('{schema}.{table}') IS NOT NULL") == 't'
    for operation, columns in sorted(operations.items()):
        assert operation in ('select', 'insert', 'update') and columns
        statements.append(f'GRANT {operation.upper()} ({",".join(identifier(column) for column in sorted(columns))}) ON {identifier(schema)}.{identifier(table)} TO {identifier(role)}')
function = 'hrms_payable_balance_v1(uuid,uuid,uuid)'
assert fixture.success(f"SELECT NOT p.prosecdef FROM pg_proc p WHERE p.oid='{schema}.{function}'::regprocedure") == 't'
statements.append(f'GRANT EXECUTE ON FUNCTION {identifier(schema)}.{function} TO {identifier(role)}')
sql = ';\n'.join(statements) + ';'
fixture.success('BEGIN;' + sql + 'COMMIT;')
assert fixture.success(f"SELECT NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolreplication AND NOT rolbypassrls FROM pg_roles WHERE rolname='{role}'") == 't'
assert fixture.success(f"SELECT NOT has_column_privilege('{role}','{schema}.user','password_hash','SELECT')") == 't'
assert fixture.success(f"SELECT NOT has_table_privilege('{role}','{schema}.bank_payment_event','DELETE') AND NOT has_column_privilege('{role}','{schema}.bank_payment_item','amount_minor','UPDATE')") == 't'
record['runtimeRole'] = role
record['runtimeContractSha256'] = hashlib.sha256(sql.encode()).hexdigest()
(source.parent / 'bank-runtime-grants.sql').write_text(sql, encoding='utf-8')
source.write_text(json.dumps(record, indent=2), encoding='utf-8')
print(json.dumps({'kind': 'owned-bank-runtime-role-v1', 'schema': schema, 'role': role, 'contractSha256': record['runtimeContractSha256']}))
