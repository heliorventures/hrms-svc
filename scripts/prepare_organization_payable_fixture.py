"""Seed the reserved actual migration-domain fullchain; never discovers a target."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('receipt')
parser.add_argument('--apply', action='store_true')
args = parser.parse_args()
source = Path(args.receipt).resolve(strict=True)
record = json.loads(source.read_text(encoding='utf-8'))
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
assert record['kind'] == 'owned-controls-fullchain-v1' and record['domain'] == 'migration'
assert source.parent.parent == Path(manifest['root']).resolve()
assert record['database'] == manifest['databases']['migration']
fixture = ControlsFixture(record['sourceManifest'], 'migration')
schema, tenant = record['schema'], record['tenant']
assert re.fullmatch(r'controls_chain_[0-9]{10,25}', schema)
assert str(uuid.UUID(tenant)) == tenant and uuid.UUID(tenant).int != 0
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
assert fixture.success(f'SELECT count(*) FROM {schema}.databasechangelog') == str(record['tenantReceipts'])
assert fixture.success(f'SELECT count(*) FROM {schema}.employee') == '0'
role = 'org_payable_native_' + source.parent.name.removeprefix('fullchain-')[:16]
assert re.fullmatch(r'org_payable_native_[a-f0-9]{16}', role)
assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}'") == '0'

sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
from payables_columns import CORE, APPLICATION

def identifier(value):
    assert re.fullmatch(r'[a-z_][a-z0-9_]{0,62}', value)
    return '"' + value + '"'

# Baseline grants intentionally use only the pre-0155 named contract so native
# RED reaches the real missing actor columns instead of failing during setup.
new_columns = {'created_by_principal_id', 'updated_by_principal_id', 'actor_principal_id', 'authority_context'}
rights = {table: {operation: [c for c in columns if c not in new_columns]
                  for operation, columns in operations.items()} for table, operations in CORE.items()}
rights['actor_ref'] = {'select': ['tenant_id', 'principal_id', 'identity_version']}
rights['employee_salary_prepayment_application'] = {'select': [c for c in APPLICATION if c not in new_columns]}
rights['expense'] = {'select': ['id', 'tenant_id', 'employee_id', 'is_deleted', 'status', 'approved_by', 'approved_amount', 'currency']}
statements = [f'CREATE ROLE {identifier(role)} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOINHERIT NOREPLICATION NOBYPASSRLS',
              f'GRANT CONNECT ON DATABASE {identifier(record["database"])} TO {identifier(role)}',
              f'GRANT USAGE ON SCHEMA {identifier(schema)} TO {identifier(role)}']
for table, operations in rights.items():
    for operation, columns in operations.items():
        statements.append(f'GRANT {operation.upper()} ({",".join(identifier(c) for c in columns)}) ON {identifier(schema)}.{identifier(table)} TO {identifier(role)}')

ids = {name: str(uuid.uuid4()) for name in ('local_user', 'employee', 'expense', 'category', 'foreign_tenant_principal', 'foreign_tenant')}
# Deliberate cross-kind UUID collision. Principal identity is installed separately.
ids['principal'] = ids['local_user']
seed = f'''SET search_path={schema};
INSERT INTO "user"(id,tenant_id,username,email,password_hash) VALUES
 ('{ids['local_user']}','{tenant}','organization-actor-fixture','org-actor@example.invalid','synthetic-unused');
INSERT INTO employee(id,tenant_id,user_id,employee_code,first_name,last_name,status,date_of_joining)
 VALUES('{ids['employee']}','{tenant}','{ids['local_user']}','ORG-ACTOR-001','Synthetic','Actor','ACTIVE','2020-01-01');
INSERT INTO actor_ref(tenant_id,principal_id,display_name,identity_version,last_verified_at)
 VALUES('{tenant}','{ids['principal']}','Foreign synthetic principal',1,NOW()),
 ('{ids['foreign_tenant']}','{ids['foreign_tenant_principal']}','Principal installed only in another tenant',1,NOW());
INSERT INTO expense_category(id,tenant_id,name,code) VALUES('{ids['category']}','{tenant}','Synthetic actual expense','ORG_ACTUAL');
INSERT INTO expense(id,tenant_id,employee_id,expense_category_id,amount,approved_amount,currency,expense_date,title,status,approved_by)
 VALUES('{ids['expense']}','{tenant}','{ids['employee']}','{ids['category']}',100,100,'INR',CURRENT_DATE,'Synthetic approved actual','APPROVED','{ids['local_user']}');'''
sql = 'BEGIN;\n' + ';\n'.join(statements) + ';\n' + seed + '\nCOMMIT;'
output = source.parent / 'organization-payable-prepare.sql'
output.write_text(sql, encoding='utf-8')
print('Exact reserved fixture preparation:', output)
if args.apply:
    fixture.success(sql)
    runtime_args = list(fixture.args)
    runtime_args[runtime_args.index('-U') + 1] = role
    import subprocess
    def runtime(query):
        return subprocess.run(runtime_args, input=f'SET search_path={schema};\n' + query,
                              capture_output=True, text=True, check=False)
    identity = runtime("SELECT current_database()||'|'||current_user||'|'||host(inet_server_addr())||'|'||inet_server_port()||'|'||current_schema()")
    assert identity.returncode == 0, identity.stderr
    assert identity.stdout.strip() == f'{record["database"]}|{role}|127.0.0.1|{manifest["port"]}|{schema}'
    probes = [runtime('SELECT password_hash FROM "user" LIMIT 1'),
              runtime("UPDATE employee_liability_command SET result='{}'::jsonb"),
              runtime('DELETE FROM employee_liability_event')]
    assert all(result.returncode != 0 and 'permission denied' in result.stderr for result in probes), 'Restricted fixture must reject credential reads and immutable evidence mutations'
    (source.parent / 'organization-runtime-denials.log').write_text('\n'.join(result.stderr for result in probes), encoding='utf-8')
    record.update(ids)
    record.update(kind='owned-organization-payable-fixture-v1', runtimeRole=role,
                  runtimeContractSha256=hashlib.sha256(sql.encode()).hexdigest())
    destination = source.parent / 'organization-payable-service.json'
    destination.write_text(json.dumps(record, indent=2), encoding='utf-8')
    print('Owned organization payable fixture:', destination)
