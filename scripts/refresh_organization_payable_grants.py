"""Refresh only exact reviewed 0155 columns on the reserved fixture role."""
import json
from pathlib import Path
import re
import sys
import uuid

from owned_controls_fixture import ControlsFixture

path = Path(sys.argv[1]).resolve(strict=True)
record = json.loads(path.read_text(encoding='utf-8'))
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
assert record['kind'] == 'owned-organization-payable-fixture-v1' and record['domain'] == 'migration'
assert path.parent.parent == Path(manifest['root']).resolve()
assert record['database'] == manifest['databases']['migration']
fixture = ControlsFixture(record['sourceManifest'], 'migration')
schema, role, tenant = record['schema'], record['runtimeRole'], record['tenant']
assert re.fullmatch(r'controls_chain_[0-9]{10,25}', schema)
assert role == 'org_payable_native_' + path.parent.name.removeprefix('fullchain-')[:16]
assert re.fullmatch(r'org_payable_native_[a-f0-9]{16}', role)
assert str(uuid.UUID(tenant)) == tenant
assert fixture.success(f'SELECT tenant_id::text FROM {schema}.tenant_email_settings') == tenant
assert fixture.success(f"SELECT count(*) FROM {schema}.databasechangelog WHERE id='0155-001-organization-payable-actors'") == '1', 'Actual Liquibase 0155 receipt required'
assert fixture.success(f"SELECT count(*) FROM pg_roles WHERE rolname='{role}' AND NOT rolsuper AND NOT rolcreatedb AND NOT rolcreaterole AND NOT rolbypassrls AND rolcanlogin") == '1'
sys.path.insert(0, str(fixture.workspace / 'hrms-database/provisioning/runtime-grants'))
from payables_columns import CORE, APPLICATION, appended
rights = dict(CORE)
rights['employee_salary_prepayment_application'] = appended(APPLICATION)
def identifier(value):
    assert re.fullmatch(r'[a-z_][a-z0-9_]{0,62}', value)
    return '"' + value + '"'
statements = []
for table, operations in rights.items():
    for operation, columns in operations.items():
        statements.append(f'GRANT {operation.upper()} ({",".join(identifier(c) for c in columns)}) ON {identifier(schema)}.{identifier(table)} TO {identifier(role)}')
sql = 'BEGIN;\n' + ';\n'.join(statements) + ';\nCOMMIT;'
(path.parent / 'organization-runtime-0155-grants.sql').write_text(sql, encoding='utf-8')
fixture.success(sql)
print('Exact 0155 runtime fixture grants refreshed:', role)
