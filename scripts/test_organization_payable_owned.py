"""Restricted-login financial actor assertions in the exact reserved fullchain."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import uuid
import xml.etree.ElementTree as ET

from owned_controls_fixture import ControlsFixture

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('receipt')
parser.add_argument('--baseline-user-only', action='store_true')
parser.add_argument('--rollback-guard', action='store_true')
args = parser.parse_args()
path = Path(args.receipt).resolve(strict=True)
record = json.loads(path.read_text(encoding='utf-8'))
manifest = json.loads(Path(record['sourceManifest']).read_text(encoding='utf-8-sig'))
assert record['kind'] == 'owned-organization-payable-fixture-v1' and record['domain'] == 'migration'
assert path.parent.parent == Path(manifest['root']).resolve()
assert record['database'] == manifest['databases']['migration']
fixture = ControlsFixture(record['sourceManifest'], 'migration')
schema, role = record['schema'], record['runtimeRole']
assert re.fullmatch(r'controls_chain_[0-9]{10,25}', schema)
assert role == 'org_payable_native_' + path.parent.name.removeprefix('fullchain-')[:16]
assert re.fullmatch(r'org_payable_native_[a-f0-9]{16}', role)
for name in ('tenant', 'employee', 'local_user', 'expense', 'principal', 'foreign_tenant_principal'):
    assert str(uuid.UUID(record[name])) == record[name]
assert record['principal'] == record['local_user'], 'The identity collision case must remain deliberate'
runtime_args = list(fixture.args)
runtime_args[runtime_args.index('-U') + 1] = role
def execute(sql):
    return subprocess.run(runtime_args, input=sql, capture_output=True, text=True, check=False)
identity = execute(f"SET search_path={schema}; SELECT current_database()||'|'||current_user||'|'||host(inet_server_addr())||'|'||inet_server_port()||'|'||current_schema();")
assert identity.returncode == 0, identity.stderr
assert identity.stdout.strip() == f'{record["database"]}|{role}|127.0.0.1|{manifest["port"]}|{schema}'
bindings = dict(record)
bindings.update({name: str(uuid.uuid4()) for name in ('liability', 'allocation', 'payment', 'settlement', 'command')})
sql = (Path(__file__).parent / 'tests/organization_payable_actor_cases.sql').read_text(encoding='utf-8')
if args.baseline_user_only:
    sql = """BEGIN; SET LOCAL search_path TO :schema,public;
INSERT INTO employee_liability(id,tenant_id,employee_id,source_kind,source_id,source_version,direction,amount_minor,currency,evidence,created_by)
VALUES(:'liability',:'tenant',:'employee','EXPENSE_ACTUAL',:'expense',repeat('a',64),'PAYABLE',10000,'INR','{}',NULL); ROLLBACK;"""
if args.rollback_guard:
    assert not args.baseline_user_only
    ns = {'l': 'http://www.liquibase.org/xml/ns/dbchangelog'}
    migration = fixture.workspace / 'hrms-database/changelog/migrations/0155_organization_payable_actor/organization_payable_actor.xml'
    rollback = ET.parse(migration).getroot().find('l:changeSet/l:rollback/l:sql', ns).text.strip()
    guard = rollback[:rollback.index('END $$;') + len('END $$;')]
    assert guard.startswith('DO $$ BEGIN IF ') and 'DROP ' not in guard and 'ALTER ' not in guard
    sql = sql[:sql.index('-- A principal UUID')] + '\n' + guard.replace('${schema}', schema) + '\nROLLBACK;'
for name, value in bindings.items():
    if name == 'schema':
        sql = sql.replace(':schema', schema)
    elif isinstance(value, str):
        sql = sql.replace(":'" + name + "'", "'" + value.replace("'", "''") + "'")
assert not re.search(r":'[a-z_]+?'", sql), 'Unresolved SQL test binding'
result = execute(sql)
log = path.parent / ('organization-payable-rollback-guard.log' if args.rollback_guard else 'organization-payable-user-only-red.log' if args.baseline_user_only else 'organization-payable-native.log')
log.write_text(result.stdout + result.stderr, encoding='utf-8')
if args.rollback_guard:
    assert result.returncode != 0 and '0155 rollback refuses retained organization financial evidence' in result.stderr, result.stderr
    print('Actual immutable-evidence rollback guard refused principal history; no rollback DDL executed:', log)
    raise SystemExit(0)
if result.returncode:
    print(result.stderr[-4000:])
    raise SystemExit(result.returncode)
print('Restricted actual fullchain source/allocation/event/settlement actor assertions passed:', log)
